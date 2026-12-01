//! Settings ports for cloud fakes whose tests never open the cloud settings pages.

/// Implements `UserSettingsPort`, `AccountPort`, and `WorkspaceSettingsPort` for each type.
/// Every request fails with `RemoteError::TransientNetwork`.
macro_rules! unsupported_settings_ports {
    ($($ty:ty),+ $(,)?) => {$(
        impl affine_client::remote::UserSettingsPort for $ty {
            fn user_settings<'a>(
                &'a mut self,
                _: &'a affine_store::AccountScope,
            ) -> affine_client::remote::RemoteFuture<'a, affine_client::remote::UserSettings> {
                Box::pin(async { Err(affine_client::remote::RemoteError::TransientNetwork) })
            }

            fn update_user_settings<'a>(
                &'a mut self,
                _: &'a affine_store::AccountScope,
                _: affine_client::remote::UserSettingsPatch,
            ) -> affine_client::remote::RemoteFuture<'a, ()> {
                Box::pin(async { Err(affine_client::remote::RemoteError::TransientNetwork) })
            }
        }

        impl affine_client::remote::AccountPort for $ty {
            fn account_security<'a>(
                &'a mut self,
                _: &'a affine_store::AccountScope,
            ) -> affine_client::remote::RemoteFuture<'a, affine_client::remote::AccountSecurity> {
                Box::pin(async { Err(affine_client::remote::RemoteError::TransientNetwork) })
            }

            fn rename_account<'a>(
                &'a mut self,
                _: &'a affine_store::AccountScope,
                _: &'a str,
            ) -> affine_client::remote::RemoteFuture<'a, affine_client::remote::AccountProfile> {
                Box::pin(async { Err(affine_client::remote::RemoteError::TransientNetwork) })
            }

            fn upload_avatar<'a>(
                &'a mut self,
                _: &'a affine_store::AccountScope,
                _: &'a str,
                _: Vec<u8>,
            ) -> affine_client::remote::RemoteFuture<'a, affine_client::remote::AccountProfile> {
                Box::pin(async { Err(affine_client::remote::RemoteError::TransientNetwork) })
            }

            fn remove_avatar<'a>(
                &'a mut self,
                _: &'a affine_store::AccountScope,
            ) -> affine_client::remote::RemoteFuture<'a, ()> {
                Box::pin(async { Err(affine_client::remote::RemoteError::TransientNetwork) })
            }

            fn send_account_mail<'a>(
                &'a mut self,
                _: &'a affine_store::AccountScope,
                _: affine_client::remote::AccountMail,
            ) -> affine_client::remote::RemoteFuture<'a, ()> {
                Box::pin(async { Err(affine_client::remote::RemoteError::TransientNetwork) })
            }

            fn delete_account<'a>(
                &'a mut self,
                _: &'a affine_store::AccountScope,
            ) -> affine_client::remote::RemoteFuture<'a, ()> {
                Box::pin(async { Err(affine_client::remote::RemoteError::TransientNetwork) })
            }
        }

        impl affine_client::remote::WorkspaceSettingsPort for $ty {
            fn workspace_quota<'a>(
                &'a mut self,
                _: &'a affine_store::AccountScope,
                _: &'a str,
            ) -> affine_client::remote::RemoteFuture<'a, affine_client::remote::WorkspaceQuota> {
                Box::pin(async { Err(affine_client::remote::RemoteError::TransientNetwork) })
            }

            fn workspace_sharing<'a>(
                &'a mut self,
                _: &'a affine_store::AccountScope,
                _: &'a str,
            ) -> affine_client::remote::RemoteFuture<'a, affine_client::remote::WorkspaceSharing> {
                Box::pin(async { Err(affine_client::remote::RemoteError::TransientNetwork) })
            }

            fn update_workspace_sharing<'a>(
                &'a mut self,
                _: &'a affine_store::AccountScope,
                _: &'a str,
                _: affine_client::remote::WorkspaceSharingPatch,
            ) -> affine_client::remote::RemoteFuture<'a, affine_client::remote::WorkspaceSharing> {
                Box::pin(async { Err(affine_client::remote::RemoteError::TransientNetwork) })
            }
        }
    )+};
}
