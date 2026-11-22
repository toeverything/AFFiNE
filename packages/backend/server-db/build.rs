use std::{env, fmt::Write as _, fs, path::PathBuf};

use sha2::{Digest, Sha256};

fn main() {
  let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
  let backend_root = manifest_dir
    .parent()
    .expect("packages/backend/server-db must live directly under packages/backend");

  let migrations_dir = backend_root.join("server/migrations");
  let runtime_sql_dir = backend_root.join("native/src/runtime/sql");
  let server_db_sql_dir = manifest_dir.join("sql");
  let runtime_sql_path = runtime_sql_dir.join("runtime_migrations.sql");
  let embedding_sql_files = [
    "embedding.sql",
    "embedding_v2.sql",
    "embedding_v3.sql",
    "embedding_v4.sql",
  ];
  let admin_audit_sql_files = ["admin_audit_v1.sql"];
  let search_sql_files: [(&str, bool); 7] = [
    ("search_projection.sql", false),
    ("search_projection_v2.sql", false),
    ("search_projection_v3.sql", false),
    ("search_projection_v4.sql", false),
    ("search_projection_v5.sql", false),
    ("search_projection_v6.sql", false),
    ("search_projection_v7.sql", true),
  ];

  println!("cargo:rerun-if-changed={}", migrations_dir.display());
  println!("cargo:rerun-if-changed={}", runtime_sql_path.display());
  for name in &embedding_sql_files {
    println!("cargo:rerun-if-changed={}", runtime_sql_dir.join(name).display());
  }
  for name in &admin_audit_sql_files {
    println!("cargo:rerun-if-changed={}", server_db_sql_dir.join(name).display());
  }
  for (name, in_server_db) in &search_sql_files {
    let dir = if *in_server_db {
      &server_db_sql_dir
    } else {
      &runtime_sql_dir
    };
    println!("cargo:rerun-if-changed={}", dir.join(name).display());
  }

  let mut entries = Vec::new();
  for entry in fs::read_dir(&migrations_dir).expect("read packages/backend/server/migrations") {
    let entry = entry.expect("read migration dir entry");
    let sql_path = entry.path().join("migration.sql");
    if !entry.file_type().expect("file_type").is_dir() || !sql_path.is_file() {
      continue;
    }
    println!("cargo:rerun-if-changed={}", sql_path.display());
    let name = entry.file_name().to_string_lossy().into_owned();
    let bytes = fs::read(&sql_path).expect("read migration.sql");
    let checksum = hex_sha256(&bytes);
    entries.push((name, checksum));
  }
  entries.sort_by(|a, b| a.0.cmp(&b.0));
  assert!(
    !entries.is_empty(),
    "expected Prisma migrations under {}",
    migrations_dir.display()
  );

  let runtime_sql_bytes = fs::read(&runtime_sql_path).expect("read runtime_migrations.sql");
  let runtime_sql_checksum = hex_sha256(&runtime_sql_bytes);

  let mut generated = String::new();
  writeln!(
    generated,
    "pub(crate) struct BundledPrismaMigration {{\n  pub name: &'static str,\n  pub checksum: &'static str,\n  pub sql: &'static str,\n}}\n"
  )
  .unwrap();
  writeln!(
    generated,
    "pub(crate) const BUNDLED_RUNTIME_MIGRATIONS_CHECKSUM: &str = {:?};\n",
    runtime_sql_checksum
  )
  .unwrap();
  writeln!(
    generated,
    "pub(crate) const BUNDLED_RUNTIME_MIGRATIONS_SQL: &str = include_str!(concat!(env!(\"CARGO_MANIFEST_DIR\"), \"/../native/src/runtime/sql/runtime_migrations.sql\"));\n"
  )
  .unwrap();

  writeln!(
    generated,
    "pub(crate) struct BundledNativeComponentMigration {{\n  pub version: i32,\n  pub checksum: &'static str,\n  pub sql: &'static str,\n}}\n"
  )
  .unwrap();
  writeln!(
    generated,
    "pub(crate) const BUNDLED_EMBEDDING_MIGRATIONS: &[BundledNativeComponentMigration] = &["
  )
  .unwrap();
  for (idx, file) in embedding_sql_files.iter().enumerate() {
    let bytes = fs::read(runtime_sql_dir.join(file)).expect("read embedding sql");
    let checksum = hex_sha256(&bytes);
    let rel = format!("/../native/src/runtime/sql/{file}");
    writeln!(
      generated,
      "  BundledNativeComponentMigration {{\n    version: {},\n    checksum: {:?},\n    sql: include_str!(concat!(env!(\"CARGO_MANIFEST_DIR\"), {:?})),\n  }},",
      idx + 1,
      checksum,
      rel
    )
    .unwrap();
  }
  writeln!(generated, "];\n").unwrap();

  writeln!(
    generated,
    "pub(crate) const BUNDLED_SEARCH_PROJECTION_MIGRATIONS: &[BundledNativeComponentMigration] = &["
  )
  .unwrap();
  for (idx, (file, in_server_db)) in search_sql_files.iter().enumerate() {
    let (full_path, rel) = if *in_server_db {
      (server_db_sql_dir.join(file), format!("/sql/{file}"))
    } else {
      (runtime_sql_dir.join(file), format!("/../native/src/runtime/sql/{file}"))
    };
    let bytes = fs::read(&full_path).expect("read search_projection sql");
    let checksum = hex_sha256(&bytes);
    writeln!(
      generated,
      "  BundledNativeComponentMigration {{\n    version: {},\n    checksum: {:?},\n    sql: include_str!(concat!(env!(\"CARGO_MANIFEST_DIR\"), {:?})),\n  }},",
      idx + 1,
      checksum,
      rel
    )
    .unwrap();
  }
  writeln!(generated, "];\n").unwrap();
  writeln!(
    generated,
    "pub(crate) const BUNDLED_ADMIN_AUDIT_MIGRATIONS: &[BundledNativeComponentMigration] = &["
  )
  .unwrap();
  for (idx, file) in admin_audit_sql_files.iter().enumerate() {
    let bytes = fs::read(server_db_sql_dir.join(file)).expect("read admin_audit sql");
    let checksum = hex_sha256(&bytes);
    let rel = format!("/sql/{file}");
    writeln!(
      generated,
      "  BundledNativeComponentMigration {{\n    version: {},\n    checksum: {:?},\n    sql: include_str!(concat!(env!(\"CARGO_MANIFEST_DIR\"), {:?})),\n  }},",
      idx + 1,
      checksum,
      rel
    )
    .unwrap();
  }
  writeln!(generated, "];\n").unwrap();
  writeln!(
    generated,
    "pub(crate) const BUNDLED_PRISMA_MIGRATIONS: &[BundledPrismaMigration] = &["
  )
  .unwrap();
  for (name, checksum) in entries {
    let rel = format!("/../server/migrations/{name}/migration.sql");
    writeln!(
      generated,
      "  BundledPrismaMigration {{\n    name: {:?},\n    checksum: {:?},\n    sql: include_str!(concat!(env!(\"CARGO_MANIFEST_DIR\"), {:?})),\n  }},",
      name, checksum, rel
    )
    .unwrap();
  }
  writeln!(generated, "];").unwrap();

  let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR"));
  fs::write(out_dir.join("bundled_migrations.rs"), generated).expect("write bundled_migrations.rs");
}

fn hex_sha256(bytes: &[u8]) -> String {
  let digest = Sha256::digest(bytes);
  let mut out = String::with_capacity(digest.len() * 2);
  for b in digest {
    let _ = write!(out, "{b:02x}");
  }
  out
}
