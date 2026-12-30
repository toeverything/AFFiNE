use affine_client::admin::{
    AdminError, AdminResult, AdminUser, ImportOutcome, NewUser, UserPage, UserPatch, UserQuery,
};
use affine_store::AccountScope;
use serde_json::{Map, Value, json};

use super::{ADMIN_FEATURE, errors::not_self};
use crate::{
    http::{CompatV027Adapter, RawHttpTransport, protocol},
    json_decode::{
        as_object, opt_bool, opt_string, req_bool, req_string, req_string_vec, val_array,
    },
};

const LIST_USERS: &str = "query listUsers($filter: ListUserInput!) { users(filter: $filter) { id name email disabled features hasPassword emailVerified avatarUrl } usersCount(filter: $filter) }";
const USER_BY_EMAIL: &str = "query getUserByEmail($email: String!) { userByEmail(email: $email) { id name email disabled features hasPassword emailVerified avatarUrl } }";
const CREATE_USER: &str =
    "mutation createUser($input: CreateUserInput!) { createUser(input: $input) { id } }";
const UPDATE_USER: &str = "mutation updateAccount($id: String!, $input: ManageUserInput!) { updateUser(id: $id, input: $input) { id } }";
const BAN_USER: &str = "mutation disableUser($id: String!) { banUser(id: $id) { id disabled } }";
const ENABLE_USER: &str =
    "mutation enableUser($id: String!) { enableUser(id: $id) { id disabled } }";
const DELETE_USER: &str = "mutation deleteUser($id: String!) { deleteUser(id: $id) { success } }";
const IMPORT_USERS: &str = "mutation ImportUsers($input: ImportUsersInput!) { importUsers(input: $input) { __typename ... on UserType { id email } ... on UserImportFailedType { email error } } }";
const PASSWORD_LINK: &str = "mutation createChangePasswordUrl($callbackUrl: String!, $userId: String!) { createChangePasswordUrl(callbackUrl: $callbackUrl, userId: $userId) }";
const SET_FEATURES: &str = "mutation updateAccountFeatures($userId: String!, $features: [FeatureType!]!) { updateUserFeatures(id: $userId, features: $features) }";
/// The web page that finishes a password change link.
const PASSWORD_CALLBACK: &str = "/auth/changePassword";

fn decode_admin_user(value: &Value, what: &str) -> AdminResult<AdminUser> {
    let err = || AdminError::from(protocol(what));
    let obj = as_object(value).map_err(|_| err())?;
    let features = req_string_vec(obj, "features").map_err(|_| err())?;
    Ok(AdminUser {
        is_admin: features.iter().any(|feature| feature == ADMIN_FEATURE),
        id: req_string(obj, "id").map_err(|_| err())?,
        name: req_string(obj, "name").map_err(|_| err())?,
        email: req_string(obj, "email").map_err(|_| err())?,
        email_verified: req_bool(obj, "emailVerified").map_err(|_| err())?,
        has_password: opt_bool(obj, "hasPassword").map_err(|_| err())?,
        avatar_url: opt_string(obj, "avatarUrl").map_err(|_| err())?,
        disabled: req_bool(obj, "disabled").map_err(|_| err())?,
    })
}

fn user_input(user: &NewUser) -> Value {
    let mut input = Map::new();
    input.insert("email".into(), json!(user.email));
    if let Some(name) = user.name.as_deref().filter(|name| !name.trim().is_empty()) {
        input.insert("name".into(), json!(name));
    }
    if let Some(password) = user
        .password
        .as_deref()
        .filter(|password| !password.is_empty())
    {
        input.insert("password".into(), json!(password));
    }
    Value::Object(input)
}

impl<T: RawHttpTransport> CompatV027Adapter<T> {
    pub(super) async fn admin_list_users(
        &mut self,
        scope: &AccountScope,
        query: &UserQuery,
    ) -> AdminResult<UserPage> {
        let mut filter = json!({ "first": query.limit(), "skip": query.offset() });
        if let Some(keyword) = query.keyword() {
            filter["keyword"] = json!(keyword);
        }
        if query.admins_only() {
            filter["features"] = json!([ADMIN_FEATURE]);
        }
        let data = self
            .admin_graphql(scope, "listUsers", LIST_USERS, json!({ "filter": filter }))
            .await?;
        let users = val_array(&data["users"])
            .map_err(|_| AdminError::from(protocol("Invalid user list")))?
            .iter()
            .map(|item| decode_admin_user(item, "Invalid user list"))
            .collect::<AdminResult<Vec<_>>>()?;
        let total_count = data["usersCount"]
            .as_u64()
            .and_then(|count| u32::try_from(count).ok())
            .ok_or_else(|| AdminError::from(protocol("Invalid user count")))?;
        Ok(UserPage {
            users,
            total_count,
            // `0.27` servers do not report a seat limit for accounts.
            seat_limit: None,
        })
    }

    pub(super) async fn admin_user_by_email(
        &mut self,
        scope: &AccountScope,
        email: &str,
    ) -> AdminResult<Option<AdminUser>> {
        let data = self
            .admin_graphql(
                scope,
                "getUserByEmail",
                USER_BY_EMAIL,
                json!({ "email": email }),
            )
            .await?;
        match data.get("userByEmail") {
            None | Some(Value::Null) => Ok(None),
            Some(user) => Ok(Some(decode_admin_user(user, "Invalid user")?)),
        }
    }

    pub(super) async fn admin_create_user(
        &mut self,
        scope: &AccountScope,
        user: &NewUser,
    ) -> AdminResult<String> {
        let data: Value = self
            .admin_graphql(
                scope,
                "createUser",
                CREATE_USER,
                json!({ "input": user_input(user) }),
            )
            .await?;
        data["createUser"]["id"]
            .as_str()
            .map(str::to_owned)
            .ok_or_else(|| AdminError::from(protocol("Created user has no ID")))
    }

    pub(super) async fn admin_update_user(
        &mut self,
        scope: &AccountScope,
        user_id: &str,
        patch: &UserPatch,
    ) -> AdminResult<()> {
        let mut input = Map::new();
        if let Some(name) = &patch.name {
            input.insert("name".into(), json!(name));
        }
        if let Some(email) = &patch.email {
            input.insert("email".into(), json!(email));
        }
        if input.is_empty() {
            return Ok(());
        }
        let data: Value = self
            .admin_graphql(
                scope,
                "updateAccount",
                UPDATE_USER,
                json!({ "id": user_id, "input": input }),
            )
            .await?;
        match data["updateUser"]["id"].as_str() {
            Some(id) if id == user_id => Ok(()),
            _ => Err(AdminError::from(protocol("Updated user has another ID"))),
        }
    }

    async fn admin_set_disabled(
        &mut self,
        scope: &AccountScope,
        user_id: &str,
        (operation, document, field, disabled): (&str, &str, &str, bool),
    ) -> AdminResult<()> {
        let data: Value = self
            .admin_graphql(scope, operation, document, json!({ "id": user_id }))
            .await?;
        if data[field]["disabled"].as_bool() == Some(disabled) {
            Ok(())
        } else {
            Err(AdminError::from(protocol("User state has no receipt")))
        }
    }

    pub(super) async fn admin_restore_user(
        &mut self,
        scope: &AccountScope,
        user_id: &str,
    ) -> AdminResult<()> {
        self.admin_set_disabled(
            scope,
            user_id,
            ("enableUser", ENABLE_USER, "enableUser", false),
        )
        .await
    }

    pub(super) async fn admin_ban_user(
        &mut self,
        scope: &AccountScope,
        user_id: &str,
    ) -> AdminResult<()> {
        not_self(scope, user_id)?;
        self.admin_set_disabled(scope, user_id, ("disableUser", BAN_USER, "banUser", true))
            .await
    }

    pub(super) async fn admin_delete_user(
        &mut self,
        scope: &AccountScope,
        user_id: &str,
    ) -> AdminResult<()> {
        not_self(scope, user_id)?;
        let data: Value = self
            .admin_graphql(scope, "deleteUser", DELETE_USER, json!({ "id": user_id }))
            .await?;
        match data["deleteUser"]["success"].as_bool() {
            Some(true) => Ok(()),
            _ => Err(AdminError::from(protocol("User deletion has no receipt"))),
        }
    }

    pub(super) async fn admin_import_users(
        &mut self,
        scope: &AccountScope,
        users: &[NewUser],
    ) -> AdminResult<Vec<ImportOutcome>> {
        if users.is_empty() {
            return Ok(Vec::new());
        }
        let rows: Vec<Value> = users.iter().map(user_input).collect();
        let data = self
            .admin_graphql(
                scope,
                "ImportUsers",
                IMPORT_USERS,
                json!({ "input": { "users": rows } }),
            )
            .await?;
        let results = val_array(&data["importUsers"])
            .map_err(|_| AdminError::from(protocol("Invalid import result")))?;
        if results.len() != users.len() {
            return Err(AdminError::from(protocol(
                "Import result has another length",
            )));
        }
        results
            .into_iter()
            .map(|row| {
                let email = row["email"].as_str().map(str::to_owned);
                match (row["__typename"].as_str(), email) {
                    (Some("UserType"), Some(email)) => Ok(ImportOutcome::Created {
                        email,
                        user_id: row["id"]
                            .as_str()
                            .ok_or_else(|| AdminError::from(protocol("Imported user has no ID")))?
                            .to_owned(),
                    }),
                    (Some("UserImportFailedType"), Some(email)) => Ok(ImportOutcome::Failed {
                        email,
                        reason: row["error"].as_str().unwrap_or_default().to_owned(),
                    }),
                    _ => Err(AdminError::from(protocol("Unknown import result"))),
                }
            })
            .collect()
    }

    pub(super) async fn admin_password_reset_link(
        &mut self,
        scope: &AccountScope,
        user_id: &str,
    ) -> AdminResult<String> {
        let data: Value = self
            .admin_graphql(
                scope,
                "createChangePasswordUrl",
                PASSWORD_LINK,
                json!({ "callbackUrl": PASSWORD_CALLBACK, "userId": user_id }),
            )
            .await?;
        data["createChangePasswordUrl"]
            .as_str()
            .filter(|link| !link.is_empty())
            .map(str::to_owned)
            .ok_or_else(|| AdminError::from(protocol("Password link is missing")))
    }

    /// `0.27` servers know one user feature, so the feature list is the administrator flag.
    /// The caller stays an administrator, so a revoke never removes the last one.
    pub(super) async fn admin_set_admin(
        &mut self,
        scope: &AccountScope,
        user_id: &str,
        admin: bool,
    ) -> AdminResult<()> {
        if !admin {
            not_self(scope, user_id)?;
        }
        let features: &[&str] = if admin { &[ADMIN_FEATURE] } else { &[] };
        let data: Value = self
            .admin_graphql(
                scope,
                "updateAccountFeatures",
                SET_FEATURES,
                json!({ "userId": user_id, "features": features }),
            )
            .await?;
        let granted = data["updateUserFeatures"]
            .as_array()
            .ok_or_else(|| AdminError::from(protocol("Feature change has no receipt")))?
            .iter()
            .any(|feature| feature == ADMIN_FEATURE);
        if granted == admin {
            Ok(())
        } else {
            Err(AdminError::from(protocol("Feature change did not apply")))
        }
    }
}
