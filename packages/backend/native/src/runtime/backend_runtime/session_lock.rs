use sqlx::{PgConnection, Postgres, pool::PoolConnection};

pub(super) struct SessionLockConnection(Option<PoolConnection<Postgres>>);

impl SessionLockConnection {
  pub(super) fn new(connection: PoolConnection<Postgres>) -> Self {
    Self(Some(connection))
  }

  pub(super) fn connection(&mut self) -> &mut PgConnection {
    self.0.as_deref_mut().expect("session lock connection is active")
  }

  pub(super) async fn release(&mut self) -> sqlx::Result<()> {
    if let Some(connection) = &mut self.0 {
      sqlx::query("SELECT pg_advisory_unlock_all()")
        .execute(&mut **connection)
        .await?;
      self.0.take();
    }
    Ok(())
  }
}

impl Drop for SessionLockConnection {
  fn drop(&mut self) {
    // Cancellation or a failed unlock can leave locks on the session.
    if let Some(connection) = &mut self.0 {
      connection.close_on_drop();
    }
  }
}
