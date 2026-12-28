use std::collections::BTreeSet;

use affine_core::access_control::{
  ReservedDocumentClassification, UserdataTable, classify_reserved_document, userdata_document_id,
};
use affine_doc_loader::{apply_favorites, apply_workspace_db, evaluate_collection, project_orm_records};
use chrono::Utc;
use sqlx::{PgPool, Row};

use super::{
  RuntimeError, RuntimeResult, is_ordinary_workspace_doc,
  legacy_workspace::load_root_scope_metadata,
  load_doc_states_in, load_legacy_workspace, load_workspace_doc_states_in,
  permission::{PermissionAuthorizer, PermissionTelemetry},
  types, workspace_lifecycle_active_in,
};
use crate::runtime::{Deployment, storage_runtime::load_current_doc};

const REQUIRED_DOCUMENT_LIMIT: usize = 64;

pub(super) struct ScopeCompiler {
  pool: PgPool,
  authorizer: PermissionAuthorizer,
}

impl ScopeCompiler {
  #[cfg(test)]
  pub(super) fn new(pool: PgPool, deployment: Deployment) -> Self {
    Self::with_telemetry(pool, deployment, PermissionTelemetry::default())
  }

  pub(super) fn with_telemetry(pool: PgPool, deployment: Deployment, telemetry: PermissionTelemetry) -> Self {
    Self {
      authorizer: PermissionAuthorizer::with_telemetry(pool.clone(), deployment, telemetry),
      pool,
    }
  }

  pub(super) async fn compile(
    &self,
    input: types::CompileScopeInput,
  ) -> RuntimeResult<types::RuntimeTurnScopeSnapshot> {
    validate_selectors(&input.workspace_id, &input.selectors)?;
    if input.selectors.is_empty() {
      return Ok(snapshot(
        input.selectors,
        Vec::new(),
        Vec::new(),
        input.preferred_source_ids.unwrap_or_default(),
      ));
    }
    let collection = input.selectors.iter().any(|selector| selector.kind == "collection");
    let favorite = collection || input.selectors.iter().any(|selector| selector.kind == "favorite");
    let metadata = collection || input.selectors.iter().any(|selector| selector.kind == "tag");
    let projected = if metadata {
      load_root_scope_metadata(&self.pool, &input.workspace_id)
        .await
        .map(Some)
    } else {
      load_legacy_workspace(&self.pool, &input.workspace_id).await
    };
    let mut transaction = self
      .pool
      .begin()
      .await
      .map_err(|error| RuntimeError::database("begin workspace scope read", error))?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY")
      .execute(&mut *transaction)
      .await
      .map_err(|error| RuntimeError::database("configure workspace scope snapshot", error))?;
    let inventory_active = workspace_lifecycle_active_in(&mut transaction).await?;
    let (mut facts, aliases) = if inventory_active {
      let metadata = match projected {
        Ok(root) => root.map(|root| root.facts),
        Err(RuntimeError::SearchSourceInvalid(_) | RuntimeError::CurrentDocLimit) => None,
        Err(error) => return Err(error),
      };
      (
        metadata.unwrap_or_else(|| affine_doc_loader::WorkspaceFacts {
          complete: false,
          documents: Vec::new(),
          tags: Vec::new(),
          collections: Vec::new(),
        }),
        std::collections::BTreeMap::new(),
      )
    } else {
      let legacy = projected?.ok_or_else(|| RuntimeError::invalid_state("workspace_lifecycle_status_changed"))?;
      (legacy.facts, legacy.aliases)
    };
    if inventory_active {
      let states = if metadata || favorite {
        load_workspace_doc_states_in(&mut transaction, &input.workspace_id).await?
      } else {
        let doc_ids = input
          .selectors
          .iter()
          .filter(|selector| selector.kind == "document")
          .map(|selector| selector.id.clone())
          .collect::<Vec<_>>();
        load_doc_states_in(&mut transaction, &input.workspace_id, &doc_ids).await?
      };
      let mut metadata = facts
        .documents
        .into_iter()
        .map(|doc| (doc.id.clone(), doc))
        .collect::<std::collections::BTreeMap<_, _>>();
      facts.documents = states
        .into_iter()
        .filter(|doc| is_ordinary_workspace_doc(&input.workspace_id, &doc.doc_id))
        .map(|state| {
          let mut doc = metadata
            .remove(&state.doc_id)
            .unwrap_or_else(|| affine_doc_loader::DocumentFacts {
              id: state.doc_id,
              ..Default::default()
            });
          doc.trash = state.lifecycle.as_deref() == Some("trashed");
          doc
        })
        .collect();
    }
    transaction
      .commit()
      .await
      .map_err(|error| RuntimeError::database("commit workspace scope read", error))?;

    if collection {
      let properties_id = format!("db${}$docProperties", input.workspace_id);
      if let Some(properties) = load_current_doc(&self.pool, &input.workspace_id, &properties_id).await? {
        let records = project_orm_records(&properties.blob)
          .map_err(|error| RuntimeError::invalid_state(format!("workspace properties projection failed: {error}")))?;
        apply_workspace_db(&mut facts.documents, &records);
      }
      self
        .enrich_product_facts(&input.workspace_id, &mut facts.documents)
        .await?;
    }
    if favorite {
      let favorite_id = userdata_document_id(&input.user_id, &input.workspace_id, UserdataTable::Favorite)
        .map_err(|_| RuntimeError::invalid_input("userdata_subject_denied"))?;
      if let Some(favorite) = load_current_doc(&self.pool, &input.workspace_id, &favorite_id).await? {
        let records = project_orm_records(&favorite.blob)
          .map_err(|error| RuntimeError::invalid_state(format!("favorite projection failed: {error}")))?;
        apply_favorites(&mut facts.documents, &records);
      }
    }

    let readable = self
      .authorizer
      .filter_readable_docs(
        &input.workspace_id,
        &input.user_id,
        facts
          .documents
          .iter()
          .map(|doc| aliases.get(&doc.id).cloned().unwrap_or_else(|| doc.id.clone()))
          .collect(),
      )
      .await?;
    let readable = facts
      .documents
      .iter()
      .filter(|doc| readable.contains(aliases.get(&doc.id).unwrap_or(&doc.id)))
      .map(|doc| doc.id.clone())
      .collect::<BTreeSet<_>>();
    let active = facts
      .documents
      .iter()
      .filter(|doc| !doc.trash && readable.contains(&doc.id))
      .map(|doc| doc.id.clone())
      .collect::<BTreeSet<_>>();
    let mut required_docs = BTreeSet::new();
    let mut required_artifacts = BTreeSet::new();
    for selector in &input.selectors {
      match selector.kind.as_str() {
        "document" => {
          if readable.contains(&selector.id) {
            required_docs.insert(selector.id.clone());
          }
        }
        "tag" => {
          let tag = facts
            .tags
            .iter()
            .find(|tag| tag.id == selector.id)
            .ok_or_else(|| RuntimeError::invalid_input("scope_selector_not_found"))?;
          required_docs.extend(tag.document_ids.iter().filter(|id| active.contains(*id)).cloned());
        }
        "collection" => {
          let collection = facts
            .collections
            .iter()
            .find(|collection| collection.id == selector.id)
            .ok_or_else(|| RuntimeError::invalid_input("scope_selector_not_found"))?;
          let resolved = evaluate_collection(collection, &facts.documents, Utc::now())
            .map_err(|error| RuntimeError::invalid_input(format!("scope_selector_unsupported: {error}")))?;
          required_docs.extend(resolved.into_iter().filter(|id| active.contains(id)));
        }
        "favorite" => {
          required_docs.extend(
            facts
              .documents
              .iter()
              .filter(|doc| doc.favorite && active.contains(&doc.id))
              .map(|doc| doc.id.clone()),
          );
        }
        "artifact" => {
          if self
            .artifact_is_readable(&input.workspace_id, &input.user_id, &selector.id)
            .await?
          {
            required_artifacts.insert(selector.id.clone());
          }
        }
        _ => return Err(RuntimeError::invalid_input("scope_selector_unsupported")),
      }
    }
    if required_docs.len() > REQUIRED_DOCUMENT_LIMIT {
      return Err(RuntimeError::invalid_input("scope_required_document_limit_exceeded"));
    }
    Ok(snapshot(
      input.selectors,
      required_docs
        .into_iter()
        .map(|id| aliases.get(&id).cloned().unwrap_or(id))
        .collect(),
      required_artifacts.into_iter().collect(),
      input
        .preferred_source_ids
        .unwrap_or_default()
        .into_iter()
        .map(|id| aliases.get(&id).cloned().unwrap_or(id))
        .collect(),
    ))
  }

  async fn enrich_product_facts(
    &self,
    workspace_id: &str,
    documents: &mut [affine_doc_loader::DocumentFacts],
  ) -> RuntimeResult<()> {
    let rows = sqlx::query(
      r#"SELECT page.page_id,page.title,policy.visibility
      FROM workspace_pages page LEFT JOIN doc_access_policies policy
        ON policy.workspace_id=page.workspace_id AND policy.doc_id=page.page_id
      WHERE page.workspace_id=$1"#,
    )
    .bind(workspace_id)
    .fetch_all(&self.pool)
    .await
    .map_err(|error| RuntimeError::database("load scope product facts failed", error))?;
    for row in rows {
      let id: String = row.get("page_id");
      if let Some(document) = documents.iter_mut().find(|document| document.id == id) {
        if let Some(title) = row.get::<Option<String>, _>("title") {
          document.title = title;
        }
        document.shared = row.get::<Option<String>, _>("visibility").as_deref() == Some("public");
      }
    }
    Ok(())
  }

  async fn artifact_is_readable(&self, workspace_id: &str, user_id: &str, artifact_id: &str) -> RuntimeResult<bool> {
    let id = artifact_id
      .parse::<uuid::Uuid>()
      .map_err(|_| RuntimeError::invalid_input("artifact_id_invalid"))?;
    sqlx::query_scalar::<_, bool>(
      r#"SELECT EXISTS(
        SELECT 1 FROM workspace_artifacts artifact
        JOIN workspace_members member ON member.workspace_id=artifact.workspace_id
          AND member.user_id=$2 AND member.state='active'
        WHERE artifact.workspace_id=$1 AND artifact.id=$3 AND artifact.status='ready'
      )"#,
    )
    .bind(workspace_id)
    .bind(user_id)
    .bind(id)
    .fetch_one(&self.pool)
    .await
    .map_err(|error| RuntimeError::database("filter scope artifact permissions failed", error))
  }
}

fn snapshot(
  selectors: Vec<types::ScopeSelectorInput>,
  required_doc_ids: Vec<String>,
  required_artifact_ids: Vec<String>,
  preferred_source_ids: Vec<String>,
) -> types::RuntimeTurnScopeSnapshot {
  let mode = if selectors.is_empty() { "workspace" } else { "required" }.to_string();
  types::RuntimeTurnScopeSnapshot {
    version: 1,
    resolved_at: Utc::now().format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string(),
    selectors,
    required_doc_ids: required_doc_ids.clone(),
    required_artifact_ids: required_artifact_ids.clone(),
    preferred_source_ids: preferred_source_ids.clone(),
    retrieval: types::RuntimeRetrievalScope {
      mode,
      required_doc_ids,
      required_artifact_ids,
      preferred_source_ids,
    },
  }
}

fn validate_selectors(workspace_id: &str, selectors: &[types::ScopeSelectorInput]) -> RuntimeResult<()> {
  if selectors.len() > 100 {
    return Err(RuntimeError::invalid_input("scope_selector_limit_exceeded"));
  }
  for selector in selectors {
    if selector.id.is_empty()
      || !matches!(
        classify_reserved_document(workspace_id, &selector.id),
        ReservedDocumentClassification::Ordinary
      )
      || !matches!(selector.source.as_str(), "draft" | "focus" | "message")
    {
      return Err(RuntimeError::invalid_input("scope_selector_invalid"));
    }
  }
  Ok(())
}

#[cfg(test)]
mod tests {
  use y_octo::{DocOptions, Value};

  use super::*;

  #[tokio::test]
  async fn selector_contract_rejects_invalid_inputs_and_compiles_current_facts() {
    assert!(
      validate_selectors(
        "workspace",
        &[types::ScopeSelectorInput {
          kind: "favorite".to_string(),
          id: "userdata$user$workspace$favorite".to_string(),
          name: None,
          source: "draft".to_string(),
        }]
      )
      .is_err()
    );
    assert!(
      validate_selectors(
        "workspace",
        &[types::ScopeSelectorInput {
          kind: "favorite".to_string(),
          id: "favorite".to_string(),
          name: None,
          source: "client-expanded".to_string(),
        }]
      )
      .is_err()
    );

    let Ok(database_url) = std::env::var("DATABASE_URL") else {
      return;
    };
    let _guard = crate::runtime::backend_runtime::SEARCH_TEST_LOCK.lock().await;
    let pool = PgPool::connect(&database_url).await.unwrap();
    crate::runtime::migrations::migrate_search_tables(&pool).await.unwrap();
    sqlx::query(
      "DELETE FROM storage_reconciliation_checkpoints WHERE kind='workspace_doc_lifecycle_activation' AND \
       scope='global'",
    )
    .execute(&pool)
    .await
    .unwrap();
    let legacy_relations: Vec<Option<String>> = sqlx::query_scalar(
      "SELECT to_regclass(name) FROM \
       unnest(ARRAY['workspace_permission_revisions','workspace_permission_changes','search_runtime_generations']) \
       name",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert!(legacy_relations.into_iter().all(|relation| relation.is_none()));
    let suffix = uuid::Uuid::new_v4().simple().to_string();
    let user_id = format!("scope-user-{suffix}");
    let collaborator_id = format!("scope-collaborator-{suffix}");
    let workspace_id = format!("scope-workspace-{suffix}");
    let doc_id = format!("scope-doc-{suffix}");
    let favorite_doc_id = userdata_document_id(&user_id, &workspace_id, UserdataTable::Favorite).unwrap();
    let root = affine_doc_loader::add_doc_to_root_doc(Vec::new(), &doc_id, None).unwrap();
    let favorite = DocOptions::new().build();
    let mut record = favorite.get_or_create_map("favorite-record").unwrap();
    record
      .insert("key".to_string(), Value::from(format!("doc:{doc_id}")))
      .unwrap();

    sqlx::query(
      r#"INSERT INTO users (id,name,email,registered,email_verified,disabled)
      VALUES($1,'Scope User',$2,true,clock_timestamp(),false)"#,
    )
    .bind(&user_id)
    .bind(format!("{suffix}@example.com"))
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
      r#"INSERT INTO users (id,name,email,registered,email_verified,disabled)
      VALUES($1,'Scope Collaborator',$2,true,clock_timestamp(),false)"#,
    )
    .bind(&collaborator_id)
    .bind(format!("collaborator-{suffix}@example.com"))
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO workspaces(id) VALUES($1)")
      .bind(&workspace_id)
      .execute(&pool)
      .await
      .unwrap();
    sqlx::query("INSERT INTO workspace_access_policies(workspace_id) VALUES($1) ON CONFLICT DO NOTHING")
      .bind(&workspace_id)
      .execute(&pool)
      .await
      .unwrap();
    sqlx::query("INSERT INTO workspace_members(workspace_id,user_id,role) VALUES($1,$2,'owner')")
      .bind(&workspace_id)
      .bind(&user_id)
      .execute(&pool)
      .await
      .unwrap();
    for (guid, blob) in [
      (workspace_id.as_str(), root),
      (doc_id.as_str(), vec![0, 0]),
      (favorite_doc_id.as_str(), favorite.encode_update_v1().unwrap()),
    ] {
      sqlx::query("INSERT INTO snapshots(workspace_id,guid,blob,updated_at) VALUES($1,$2,$3,clock_timestamp())")
        .bind(&workspace_id)
        .bind(guid)
        .bind(blob)
        .execute(&pool)
        .await
        .unwrap();
    }

    let compiler = ScopeCompiler::new(pool.clone(), Deployment::Cloud);
    let input = types::CompileScopeInput {
      workspace_id: workspace_id.clone(),
      user_id: user_id.clone(),
      selectors: vec![types::ScopeSelectorInput {
        kind: "favorite".to_string(),
        id: "favorite".to_string(),
        name: None,
        source: "draft".to_string(),
      }],
      preferred_source_ids: None,
    };
    let compiled = compiler.compile(input).await.unwrap();
    assert_eq!(compiled.required_doc_ids.as_slice(), std::slice::from_ref(&doc_id));

    sqlx::query("INSERT INTO workspace_members(workspace_id,user_id,role) VALUES($1,$2,'member')")
      .bind(&workspace_id)
      .bind(&collaborator_id)
      .execute(&pool)
      .await
      .unwrap();
    sqlx::query(
      r#"INSERT INTO doc_grants(workspace_id,doc_id,principal_type,principal_id,role)
      VALUES($1,$2,'user',$3,'commenter')"#,
    )
    .bind(&workspace_id)
    .bind(&doc_id)
    .bind(&collaborator_id)
    .execute(&pool)
    .await
    .unwrap();
    let explicitly_granted = compiler
      .compile(types::CompileScopeInput {
        workspace_id: workspace_id.clone(),
        user_id: collaborator_id.clone(),
        selectors: vec![types::ScopeSelectorInput {
          kind: "document".to_string(),
          id: doc_id.clone(),
          name: None,
          source: "draft".to_string(),
        }],
        preferred_source_ids: None,
      })
      .await
      .unwrap();
    assert_eq!(
      explicitly_granted.required_doc_ids.as_slice(),
      std::slice::from_ref(&doc_id)
    );

    let physical_id = format!("scope-legacy-{suffix}");
    let mut legacy_root = y_octo::Doc::new();
    legacy_root
      .apply_update_from_binary_v1(
        sqlx::query_scalar::<_, Vec<u8>>("SELECT blob FROM snapshots WHERE workspace_id=$1 AND guid=$1")
          .bind(&workspace_id)
          .fetch_one(&pool)
          .await
          .unwrap(),
      )
      .unwrap();
    legacy_root
      .get_or_create_map("spaces")
      .unwrap()
      .insert(
        doc_id.clone(),
        Value::Doc(DocOptions::new().with_guid(physical_id.clone()).build()),
      )
      .unwrap();
    sqlx::query("UPDATE snapshots SET blob=$2 WHERE workspace_id=$1 AND guid=$1")
      .bind(&workspace_id)
      .bind(legacy_root.encode_update_v1().unwrap())
      .execute(&pool)
      .await
      .unwrap();
    sqlx::query("INSERT INTO snapshots(workspace_id,guid,blob,updated_at) VALUES($1,$2,$3,clock_timestamp())")
      .bind(&workspace_id)
      .bind(&physical_id)
      .bind(&[0u8, 0][..])
      .execute(&pool)
      .await
      .unwrap();
    let aliased = compiler
      .compile(types::CompileScopeInput {
        workspace_id: workspace_id.clone(),
        user_id: user_id.clone(),
        selectors: vec![types::ScopeSelectorInput {
          kind: "document".into(),
          id: doc_id.clone(),
          name: None,
          source: "draft".into(),
        }],
        preferred_source_ids: Some(vec![doc_id.clone()]),
      })
      .await
      .unwrap();
    assert_eq!(aliased.required_doc_ids, vec![physical_id]);
    sqlx::query(
      "INSERT INTO storage_reconciliation_checkpoints(kind,scope,status) \
       VALUES('workspace_doc_lifecycle_activation','global','active') ON CONFLICT(kind,scope) DO UPDATE SET \
       status='active'",
    )
    .execute(&pool)
    .await
    .unwrap();
    let metadata_root = Value::Any(
      serde_json::from_value::<y_octo::Any>(serde_json::json!([
        {"id":doc_id,"tags":["test-tag"]}
      ]))
      .unwrap(),
    );
    legacy_root
      .get_or_create_map("meta")
      .unwrap()
      .insert("pages".into(), metadata_root)
      .unwrap();
    legacy_root
      .get_or_create_map("meta")
      .unwrap()
      .insert(
        "properties".into(),
        serde_json::from_value::<y_octo::Any>(serde_json::json!({"tags":{"options":[{"id":"test-tag"}]}})).unwrap(),
      )
      .unwrap();
    legacy_root
      .get_or_create_map("setting")
      .unwrap()
      .insert(
        "collections".into(),
        serde_json::from_value::<y_octo::Any>(serde_json::json!([{"id":"test-collection","allowList":[doc_id]}]))
          .unwrap(),
      )
      .unwrap();
    sqlx::query("UPDATE snapshots SET blob=$2 WHERE workspace_id=$1 AND guid=$1")
      .bind(&workspace_id)
      .bind(legacy_root.encode_update_v1().unwrap())
      .execute(&pool)
      .await
      .unwrap();
    for (kind, id) in [("tag", "test-tag"), ("collection", "test-collection")] {
      let scope = compiler
        .compile(types::CompileScopeInput {
          workspace_id: workspace_id.clone(),
          user_id: user_id.clone(),
          selectors: vec![types::ScopeSelectorInput {
            kind: kind.into(),
            id: id.into(),
            name: None,
            source: "draft".into(),
          }],
          preferred_source_ids: None,
        })
        .await
        .unwrap();
      assert_eq!(scope.required_doc_ids, vec![doc_id.clone()]);
    }
    let retained_sources: Vec<(String, Vec<u8>)> =
      sqlx::query_as("SELECT guid,blob FROM snapshots WHERE workspace_id=$1 AND guid<>$2")
        .bind(&workspace_id)
        .bind(&doc_id)
        .fetch_all(&pool)
        .await
        .unwrap();
    sqlx::query("UPDATE snapshots SET blob=$3 WHERE workspace_id=$1 AND guid<>$2")
      .bind(&workspace_id)
      .bind(&doc_id)
      .bind(&[255u8][..])
      .execute(&pool)
      .await
      .unwrap();
    let properties_id = format!("db${workspace_id}$docProperties");
    sqlx::query("INSERT INTO snapshots(workspace_id,guid,blob,updated_at) VALUES($1,$2,$3,clock_timestamp())")
      .bind(&workspace_id)
      .bind(&properties_id)
      .bind(&[255u8][..])
      .execute(&pool)
      .await
      .unwrap();
    for kind in ["document", "artifact"] {
      let compiled = compiler
        .compile(types::CompileScopeInput {
          workspace_id: workspace_id.clone(),
          user_id: collaborator_id.clone(),
          selectors: vec![types::ScopeSelectorInput {
            kind: kind.into(),
            id: if kind == "document" {
              doc_id.clone()
            } else {
              uuid::Uuid::new_v4().to_string()
            },
            name: None,
            source: "draft".into(),
          }],
          preferred_source_ids: None,
        })
        .await
        .unwrap();
      assert_eq!(
        compiled.required_doc_ids,
        if kind == "document" {
          vec![doc_id.clone()]
        } else {
          vec![]
        }
      );
    }
    for (guid, blob) in retained_sources {
      sqlx::query("UPDATE snapshots SET blob=$3 WHERE workspace_id=$1 AND guid=$2")
        .bind(&workspace_id)
        .bind(guid)
        .bind(blob)
        .execute(&pool)
        .await
        .unwrap();
    }
    sqlx::query("DELETE FROM snapshots WHERE workspace_id=$1 AND guid=$2")
      .bind(&workspace_id)
      .bind(&properties_id)
      .execute(&pool)
      .await
      .unwrap();

    sqlx::query("DELETE FROM workspace_members WHERE workspace_id=$1 AND user_id=$2")
      .bind(&workspace_id)
      .bind(&collaborator_id)
      .execute(&pool)
      .await
      .unwrap();
    sqlx::query("UPDATE workspace_access_policies SET sharing_enabled=false WHERE workspace_id=$1")
      .bind(&workspace_id)
      .execute(&pool)
      .await
      .unwrap();
    let non_member_grant_disabled = compiler
      .compile(types::CompileScopeInput {
        workspace_id: workspace_id.clone(),
        user_id: collaborator_id.clone(),
        selectors: vec![types::ScopeSelectorInput {
          kind: "document".to_string(),
          id: doc_id.clone(),
          name: None,
          source: "draft".to_string(),
        }],
        preferred_source_ids: None,
      })
      .await
      .unwrap();
    assert!(non_member_grant_disabled.required_doc_ids.is_empty());

    sqlx::query("DELETE FROM doc_grants WHERE workspace_id=$1 AND principal_id=$2")
      .bind(&workspace_id)
      .bind(&collaborator_id)
      .execute(&pool)
      .await
      .unwrap();
    sqlx::query(
      r#"INSERT INTO doc_access_policies(workspace_id,doc_id,visibility,public_role)
      VALUES($1,$2,'public','external')"#,
    )
    .bind(&workspace_id)
    .bind(&doc_id)
    .execute(&pool)
    .await
    .unwrap();
    let sharing_disabled = compiler
      .compile(types::CompileScopeInput {
        workspace_id: workspace_id.clone(),
        user_id: collaborator_id.clone(),
        selectors: vec![types::ScopeSelectorInput {
          kind: "document".to_string(),
          id: doc_id.clone(),
          name: None,
          source: "draft".to_string(),
        }],
        preferred_source_ids: None,
      })
      .await
      .unwrap();
    assert!(sharing_disabled.required_doc_ids.is_empty());

    sqlx::query("DELETE FROM workspace_members WHERE workspace_id=$1")
      .bind(&workspace_id)
      .execute(&pool)
      .await
      .unwrap();
    let revoked = compiler
      .compile(types::CompileScopeInput {
        workspace_id: workspace_id.clone(),
        user_id: user_id.clone(),
        selectors: vec![types::ScopeSelectorInput {
          kind: "favorite".to_string(),
          id: "favorite".to_string(),
          name: None,
          source: "draft".to_string(),
        }],
        preferred_source_ids: None,
      })
      .await
      .unwrap();
    assert!(revoked.required_doc_ids.is_empty());

    sqlx::query("DELETE FROM workspaces WHERE id=$1")
      .bind(&workspace_id)
      .execute(&pool)
      .await
      .unwrap();
    sqlx::query("DELETE FROM users WHERE id=$1")
      .bind(&user_id)
      .execute(&pool)
      .await
      .unwrap();
    sqlx::query("DELETE FROM users WHERE id=$1")
      .bind(&collaborator_id)
      .execute(&pool)
      .await
      .unwrap();
    sqlx::query(
      "DELETE FROM storage_reconciliation_checkpoints WHERE kind='workspace_doc_lifecycle_activation' AND \
       scope='global'",
    )
    .execute(&pool)
    .await
    .unwrap();
  }
}
