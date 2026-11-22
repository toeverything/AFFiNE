//! Mail templates that an edition adds to the community templates.

use serde_json::Value;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MailContent {
  pub subject: String,
  pub html: String,
}

/// The delivery worker claims only the mails that the community templates or
/// [`MailTemplateSpi::names`] can render. Other mails stay in the queue.
pub trait MailTemplateSpi: Send + Sync + 'static {
  fn names(&self) -> &'static [&'static str];

  /// Renders a queued mail. It returns `None` when `props` do not fit the template.
  fn render(&self, name: &str, props: &Value) -> Option<MailContent>;
}
