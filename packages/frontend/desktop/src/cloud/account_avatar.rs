//! Load the active account's avatar when the shell shows it.

use std::{
    future::{Future, poll_fn},
    pin::pin,
    rc::Rc,
    sync::Arc,
    task::Poll,
    time::Duration,
};

use affine_client::{auth::AccountAccess, remote::RemoteFuture};
use affine_store::AccountScope;
use ui::{
    App, Context, FontWeight, ParentElement, RenderImage, Styled, StyledImage, Task, div, px,
};

use super::{DesktopCloudState, profile_image::decode_profile_image};
use crate::{DesktopPalette, DesktopShellView};

type AvatarReader = Rc<dyn Fn(AccountScope, String) -> RemoteFuture<'static, Vec<u8>>>;

pub(crate) fn avatar_image(image: Arc<RenderImage>, edge: f32) -> ui::Img {
    ui::img(image)
        .size_full()
        .rounded(ui::px(edge / 2.0))
        .object_fit(ui::ObjectFit::Cover)
}

pub(crate) fn unknown_user_avatar(palette: DesktopPalette) -> ui::Div {
    let fg = palette.text_muted;
    div()
        .size(px(20.0))
        .flex_shrink(0.0)
        .rounded(px(10.0))
        .bg(palette.bg_pill)
        .overflow_hidden()
        .relative()
        .child(
            div()
                .absolute()
                .left(px(6.5))
                .top(px(3.5))
                .size(px(7.0))
                .rounded(px(4.0))
                .bg(fg),
        )
        .child(
            div()
                .absolute()
                .left(px(3.0))
                .top(px(12.5))
                .w(px(14.0))
                .h(px(10.0))
                .rounded(px(7.0))
                .bg(fg),
        )
}

fn avatar_initial(label: &str) -> String {
    label
        .trim()
        .chars()
        .next()
        .map(|ch| ch.to_uppercase().to_string())
        .unwrap_or_else(|| "U".to_owned())
}

pub(crate) fn user_avatar_circle(
    cloud: &DesktopCloudState,
    scope: &AccountScope,
    name: &str,
    size: f32,
    palette: DesktopPalette,
) -> ui::Div {
    let circle = div()
        .size(px(size))
        .flex_shrink(0.0)
        .rounded(px(size / 2.0));
    if let Some(image) = cloud.account_avatar_image(scope) {
        return circle.overflow_hidden().child(avatar_image(image, size));
    }
    circle
        .bg(palette.accent)
        .text_color(ui::white())
        .text_size(px((size * 0.5).clamp(10.0, 14.0)))
        .font_weight(FontWeight::SEMIBOLD)
        .flex()
        .items_center()
        .justify_center()
        .child(avatar_initial(name))
}

#[derive(Clone, Copy, Eq, PartialEq)]
struct AvatarKey<'a> {
    scope: &'a AccountScope,
    epoch: u64,
    url: &'a str,
}

struct AvatarEntry {
    scope: AccountScope,
    epoch: u64,
    url: String,
    request: u64,
    load: AvatarLoad,
}

impl AvatarEntry {
    fn key(&self) -> AvatarKey<'_> {
        AvatarKey {
            scope: &self.scope,
            epoch: self.epoch,
            url: &self.url,
        }
    }

    fn image(&self) -> Option<&Arc<RenderImage>> {
        match &self.load {
            AvatarLoad::Ready(image) => Some(image),
            _ => None,
        }
    }
}

enum AvatarLoad {
    Pending { _task: Task<()> },
    Ready(Arc<RenderImage>),
    Failed,
}

/// One entry per window, for the one account that its account controls show.
#[derive(Default)]
pub(super) struct AccountAvatar {
    reader: Option<AvatarReader>,
    entry: Option<AvatarEntry>,
    request: u64,
    sidebar_visible: bool,
    settings_visible: bool,
}

impl AccountAvatar {
    fn replace(&mut self, entry: Option<AvatarEntry>, cx: &mut App) {
        let previous = std::mem::replace(&mut self.entry, entry);
        if let Some(AvatarEntry {
            load: AvatarLoad::Ready(image),
            ..
        }) = previous
            && self
                .entry
                .as_ref()
                .and_then(AvatarEntry::image)
                .is_none_or(|current| !Arc::ptr_eq(current, &image))
        {
            cx.drop_image(image, None);
        }
    }

    pub(super) fn invalidate(&mut self, scope: &AccountScope, cx: &mut App) {
        if self
            .entry
            .as_ref()
            .is_some_and(|entry| &entry.scope == scope)
        {
            self.replace(None, cx);
        }
    }
}

impl DesktopCloudState {
    pub(crate) fn release_avatar_images(&mut self, cx: &mut App) {
        self.account_avatar.replace(None, cx);
        self.workspace_avatars.release(cx);
    }

    fn current_avatar(&self) -> Option<AvatarKey<'_>> {
        let scope = self.active_scope.as_ref()?;
        if self.access(scope) != AccountAccess::Active {
            return None;
        }
        let epoch = *self.session_epochs.get(scope)?;
        let profile = self.accounts.get(scope)?.profile.as_ref()?;
        if profile.id != scope.user_id {
            return None;
        }
        let url = profile
            .avatar_url
            .as_deref()
            .filter(|url| !url.is_empty())?;
        Some(AvatarKey { scope, epoch, url })
    }

    pub(crate) fn account_avatar_image(&self, scope: &AccountScope) -> Option<Arc<RenderImage>> {
        let entry = self.account_avatar.entry.as_ref()?;
        if &entry.scope != scope || self.current_avatar()? != entry.key() {
            return None;
        }
        entry.image().cloned()
    }

    fn finish_avatar_read(
        &mut self,
        request: u64,
        image: Option<Arc<RenderImage>>,
        cx: &mut App,
    ) -> bool {
        let Some(entry) = self.account_avatar.entry.as_ref() else {
            return false;
        };
        if entry.request != request || !matches!(entry.load, AvatarLoad::Pending { .. }) {
            return false;
        }
        if self.current_avatar() != Some(entry.key()) {
            self.account_avatar.replace(None, cx);
            return false;
        }
        if let Some(entry) = self.account_avatar.entry.as_mut() {
            entry.load = image.map_or(AvatarLoad::Failed, AvatarLoad::Ready);
        }
        true
    }
}

impl DesktopShellView {
    /// Set the host reader for the active account's profile photo.
    pub fn set_account_avatar_reader(
        &mut self,
        reader: impl Fn(AccountScope, String) -> RemoteFuture<'static, Vec<u8>> + 'static,
        cx: &mut Context<Self>,
    ) {
        self.cloud.account_avatar.reader = Some(Rc::new(reader));
        self.cloud.account_avatar.replace(None, cx);
        cx.notify();
    }

    pub(crate) fn sync_account_avatar(
        &mut self,
        sidebar_visible: bool,
        settings_visible: bool,
        cx: &mut Context<Self>,
    ) {
        let cache = &mut self.cloud.account_avatar;
        let reopened = (sidebar_visible && !cache.sidebar_visible)
            || (settings_visible && !cache.settings_visible);
        cache.sidebar_visible = sidebar_visible;
        cache.settings_visible = settings_visible;
        let key = self.cloud.current_avatar();
        if let Some(entry) = self.cloud.account_avatar.entry.as_ref()
            && key == Some(entry.key())
            && !(reopened && matches!(entry.load, AvatarLoad::Failed))
        {
            return;
        }
        let Some(key) = key.filter(|_| sidebar_visible || settings_visible) else {
            self.cloud.account_avatar.replace(None, cx);
            return;
        };
        let Some(reader) = self.cloud.account_avatar.reader.clone() else {
            return;
        };
        let (scope, epoch, url) = (key.scope.clone(), key.epoch, key.url.to_owned());
        let read_scope = scope.clone();
        let read_url = url.clone();
        let cache = &mut self.cloud.account_avatar;
        cache.request += 1;
        let request = cache.request;
        let executor = cx.background_executor().clone();
        let task = cx.spawn(async move |shell, cx| {
            let bytes = {
                let mut read = reader(read_scope, read_url);
                let mut timeout = pin!(executor.timer(Duration::from_secs(15)));
                poll_fn(|cx| {
                    if let Poll::Ready(result) = read.as_mut().poll(cx) {
                        return Poll::Ready(result.ok());
                    }
                    timeout.as_mut().poll(cx).map(|()| None)
                })
                .await
            };
            let image = match bytes {
                Some(bytes) => decode_profile_image(bytes, &executor).await.ok(),
                None => None,
            };
            let _ = shell.update(cx, |this, cx| {
                if this.cloud.finish_avatar_read(request, image, cx) {
                    cx.notify();
                }
            });
        });
        cache.replace(
            Some(AvatarEntry {
                scope,
                epoch,
                url,
                request,
                load: AvatarLoad::Pending { _task: task },
            }),
            cx,
        );
    }
}
