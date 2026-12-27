use std::{cell::RefCell, rc::Rc};

use affine_client::remote::{RemoteError, RemoteFuture};

pub(crate) type SessionNotices<S> = Rc<RefCell<Vec<(S, Option<String>, RemoteError)>>>;

pub(crate) fn noticed<'a, S: Clone + 'a, T: 'a>(
    notices: SessionNotices<S>,
    scope: &'a S,
    result: RemoteFuture<'a, T>,
) -> RemoteFuture<'a, T> {
    Box::pin(async move {
        let result = result.await;
        if let Err(error @ (RemoteError::SessionExpired | RemoteError::AccountDeleted)) = &result {
            notices
                .borrow_mut()
                .push((scope.clone(), None, error.clone()));
        }
        result
    })
}

#[cfg(test)]
mod tests {
    use std::task::{Context, Poll, Waker};

    use affine_client::remote::PublicUserLookup;

    use super::*;

    #[test]
    fn public_identity_reports_only_sender_expiry_to_session_notices() {
        let notices = SessionNotices::default();
        let mut cx = Context::from_waker(Waker::noop());
        for result in [
            Ok(PublicUserLookup::Unknown),
            Ok(PublicUserLookup::Removed),
            Err(RemoteError::SessionExpired),
        ] {
            let expected = result.clone();
            let mut call = noticed(notices.clone(), &"sender", Box::pin(async { result }));
            assert_eq!(call.as_mut().poll(&mut cx), Poll::Ready(expected));
        }
        assert_eq!(
            &*notices.borrow(),
            &[("sender", None, RemoteError::SessionExpired)]
        );
    }
}
