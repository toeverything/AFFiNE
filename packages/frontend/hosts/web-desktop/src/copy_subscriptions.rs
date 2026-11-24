use std::{cell::RefCell, collections::BTreeSet, rc::Rc};

#[derive(Clone, Default)]
pub(crate) struct CopySubscriptions {
    docs: Rc<RefCell<BTreeSet<String>>>,
}

impl CopySubscriptions {
    pub(crate) fn snapshot(&self) -> BTreeSet<String> {
        self.docs.borrow().clone()
    }

    pub(crate) fn guard(self) -> CopySubscriptionGuard {
        CopySubscriptionGuard(self)
    }
}

pub(crate) struct CopySubscriptionGuard(CopySubscriptions);

impl CopySubscriptionGuard {
    pub(crate) fn request(&self, docs: impl IntoIterator<Item = String>) {
        *self.0.docs.borrow_mut() = docs.into_iter().collect();
    }
}

impl Drop for CopySubscriptionGuard {
    fn drop(&mut self) {
        self.0.docs.borrow_mut().clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn web_copy_failure_releases_its_document_subscriptions() {
        fn load(docs: CopySubscriptions) -> Result<(), &'static str> {
            let guard = docs.clone().guard();
            guard.request(["page".to_owned()]);
            assert_eq!(docs.snapshot(), BTreeSet::from(["page".to_owned()]));
            Err("Session expired")
        }

        let docs = CopySubscriptions::default();
        assert!(load(docs.clone()).is_err());
        assert!(docs.snapshot().is_empty());
    }
}
