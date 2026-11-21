use serde::{Deserialize, Serialize};

/// One semantic state of a control: a flag (`checked`, `selected`,
/// `expanded`, `disabled`, `select_mode`) or a text (`submenu`, the local ID
/// of the menu that the control opens).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum StateValue {
  Flag(bool),
  Text(String),
}

impl From<bool> for StateValue {
  fn from(flag: bool) -> Self {
    Self::Flag(flag)
  }
}

impl From<String> for StateValue {
  fn from(text: String) -> Self {
    Self::Text(text)
  }
}
