use std::collections::BTreeMap;

use affine_desktop::cloud::{AccountScope, LastWorkspaceStore, WorkspaceNameStore};
use js_sys::Array;
use wasm_bindgen::JsCast as _;

use crate::socket::BrowserCloud;

pub(crate) struct WebWorkspaceNameStore {
    pub browser: BrowserCloud,
    pub origin: String,
}

impl WorkspaceNameStore for WebWorkspaceNameStore {
    fn load_scope(&self, scope: &AccountScope) -> BTreeMap<String, String> {
        let mut names = BTreeMap::new();
        if scope.origin.as_str() != self.origin {
            return names;
        }
        let Ok(value) = self.browser.load_workspace_names(&scope.user_id) else {
            return names;
        };
        let Ok(entries) = value.dyn_into::<Array>() else {
            return names;
        };
        for entry in entries.iter() {
            let Ok(pair) = entry.dyn_into::<Array>() else {
                continue;
            };
            if pair.length() != 2 {
                continue;
            }
            if let (Some(id), Some(name)) = (pair.get(0).as_string(), pair.get(1).as_string()) {
                let trimmed = name.trim();
                if !id.is_empty() && !trimmed.is_empty() {
                    names.insert(id, trimmed.to_owned());
                }
            }
        }
        names
    }

    fn save_name(&mut self, scope: &AccountScope, workspace_id: &str, name: &str) {
        if scope.origin.as_str() != self.origin {
            return;
        }
        let _ = self
            .browser
            .save_workspace_name(&scope.user_id, workspace_id, name);
    }

    fn remove_name(&mut self, scope: &AccountScope, workspace_id: &str) {
        if scope.origin.as_str() != self.origin {
            return;
        }
        let _ = self
            .browser
            .remove_workspace_name(&scope.user_id, workspace_id);
    }

    fn clear_scope(&mut self, scope: &AccountScope) {
        if scope.origin.as_str() != self.origin {
            return;
        }
        let _ = self.browser.clear_workspace_names(&scope.user_id);
    }
}

/// The record of the last cloud workspace in `localStorage`.
pub(crate) struct WebLastWorkspace(pub BrowserCloud);

impl LastWorkspaceStore for WebLastWorkspace {
    fn load(&self) -> Option<String> {
        self.0.load_last_workspace()
    }

    fn save(&self, value: Option<&str>) {
        self.0.save_last_workspace(value.map(str::to_owned));
    }
}
