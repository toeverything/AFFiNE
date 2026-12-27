//! On-demand raster empty-state illustration cache and view helper.
//!
//! Native targets decode bundled PNGs on the background executor as needed.
//! Web targets fetch the hashed asset URL through the host manifest and decode it
//! through the browser image decoder. Both paths share `ui_kit::raster_cache::DecodedImageCache`
//! without altering its backoff or failure semantics.

use std::{
    collections::HashMap,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};

use ui::{
    AnyElement, App, Div, Entity, FontWeight, InteractiveElement, ObjectFit, ParentElement,
    RenderImage, SharedString, Stateful, Styled, StyledImage, TextAlign, Window, div,
    prelude::FluentBuilder as _, px, svg,
};
use ui_kit::raster_cache::{DecodedImageCache, FetchDirective, FetchFailure};
use ui_tokens::{
    ThemeMode, icons,
    illustrations::{IllustrationId, illustration_asset},
};

use crate::{DesktopFlexExt, DesktopPalette, workbench::DesktopShellView};

const SCOPE: &str = "illustrations";
#[cfg(target_arch = "wasm32")]
const MAX_HOST_RETRY_WAKEUPS: u8 = 3;

static NEXT_SHELL_ID: AtomicU64 = AtomicU64::new(1);
#[allow(dead_code)]
static NEXT_REQUEST_ID: AtomicU64 = AtomicU64::new(1);

/// Returns the current scheduler-clock timestamp in milliseconds for `shell`.
fn shell_clock_ms(shell: &DesktopShellView) -> f64 {
    shell
        .cloud_clock
        .0
        .now()
        .duration_since(shell.cloud_clock.1)
        .as_secs_f64()
        * 1000.0
}

/// Releases shell-owned avatar and illustration atlas tiles when a window closes.
pub(crate) fn release_shell_images(shell: &mut DesktopShellView, cx: &mut App) {
    shell.cloud.release_avatar_images(cx);
    shell.illustrations.borrow_mut().clear(cx);
}

/// Shared host handle for empty-state illustrations.
pub(crate) type SharedIllustrations = std::rc::Rc<std::cell::RefCell<IllustrationCache>>;

#[allow(dead_code)]
#[derive(Debug)]
struct PendingFetch<T> {
    shell_id: u64,
    key: &'static str,
    generation: u64,
    payload: T,
}

#[allow(dead_code)]
struct PendingFetchRegistry<T> {
    entries: HashMap<u64, PendingFetch<T>>,
}

impl<T> Default for PendingFetchRegistry<T> {
    fn default() -> Self {
        Self {
            entries: HashMap::new(),
        }
    }
}

#[allow(dead_code)]
impl<T> PendingFetchRegistry<T> {
    fn register(&mut self, shell_id: u64, key: &'static str, generation: u64, payload: T) -> u64 {
        let request_id = NEXT_REQUEST_ID.fetch_add(1, Ordering::Relaxed);
        self.entries.insert(
            request_id,
            PendingFetch {
                shell_id,
                key,
                generation,
                payload,
            },
        );
        request_id
    }

    fn take(&mut self, request_id: u64, key: &str) -> Option<PendingFetch<T>> {
        let entry = self.entries.remove(&request_id)?;
        (entry.key == key).then_some(entry)
    }

    fn cancel(&mut self, request_id: u64) {
        self.entries.remove(&request_id);
    }

    fn clear_shell(&mut self, shell_id: u64) {
        self.entries.retain(|_, entry| entry.shell_id != shell_id);
    }
}

#[allow(dead_code)]
fn classify_http_status(status: u16) -> Result<(), FetchFailure> {
    match status {
        200..=299 => Ok(()),
        404 => Err(FetchFailure::NotFound),
        410 => Err(FetchFailure::Gone),
        _ => Err(FetchFailure::Transient),
    }
}

/// Host-owned cache for empty-state raster illustrations.
pub(crate) struct IllustrationCache {
    #[allow(dead_code)]
    shell_id: u64,
    cache: DecodedImageCache,
    #[cfg(target_arch = "wasm32")]
    retry_wakeups: HashMap<&'static str, u8>,
    #[cfg(target_arch = "wasm32")]
    wakeup_task: Option<(f64, ui::Task<()>)>,
}

impl Default for IllustrationCache {
    fn default() -> Self {
        Self {
            shell_id: NEXT_SHELL_ID.fetch_add(1, Ordering::Relaxed),
            cache: DecodedImageCache::default(),
            #[cfg(target_arch = "wasm32")]
            retry_wakeups: HashMap::new(),
            #[cfg(target_arch = "wasm32")]
            wakeup_task: None,
        }
    }
}

impl IllustrationCache {
    /// Returns the decoded image for `(id, theme)` when ready, or triggers an on-demand load.
    pub(crate) fn resolve(
        &mut self,
        id: IllustrationId,
        theme: ThemeMode,
        now_ms: f64,
        shell: &Entity<DesktopShellView>,
        window: &mut Window,
        app: &mut App,
    ) -> Option<Arc<RenderImage>> {
        let asset = illustration_asset(id, theme);
        let scope = SharedString::from(SCOPE);
        let key = SharedString::from(asset.key);
        let directive = self.cache.begin_fetch(scope, key, now_ms);
        self.cache.drain_dropped(Some(window), app);
        match directive {
            FetchDirective::Hit(image) => {
                #[cfg(target_arch = "wasm32")]
                self.retry_wakeups.remove(asset.key);
                Some(image)
            }
            FetchDirective::InFlight => None,
            FetchDirective::BackoffUntil(next_retry_ms) => {
                #[cfg(target_arch = "wasm32")]
                self.schedule_host_retry(asset.key, now_ms, next_retry_ms, shell, window, app);
                #[cfg(not(target_arch = "wasm32"))]
                let _ = (next_retry_ms, shell);
                None
            }
            FetchDirective::Start(generation) => {
                #[cfg(not(target_arch = "wasm32"))]
                {
                    let bytes = ui_tokens::illustrations::bundled_illustration_bytes(id, theme);
                    spawn_native_decode(bytes, asset.key, generation, shell, app);
                    None
                }
                #[cfg(target_arch = "wasm32")]
                {
                    if wasm_fetch::start(self.shell_id, asset.key, generation, shell, window, app)
                        .is_err()
                    {
                        // Complete synchronous bridge failures directly inside the current borrow
                        // instead of re-entering `AsyncApp::update_window` during render.
                        self.complete_web_fetch(
                            self.shell_id,
                            asset.key,
                            generation,
                            now_ms,
                            Err(FetchFailure::Transient),
                            window,
                            app,
                        );
                        if let FetchDirective::BackoffUntil(next_retry_ms) = self.cache.begin_fetch(
                            SharedString::from(SCOPE),
                            SharedString::from(asset.key),
                            now_ms,
                        ) {
                            self.schedule_host_retry(
                                asset.key,
                                now_ms,
                                next_retry_ms,
                                shell,
                                window,
                                app,
                            );
                        }
                    }
                    None
                }
            }
        }
    }

    /// Releases cached atlas tiles and deregisters any in-flight host fetches for this shell.
    pub(crate) fn clear(&mut self, app: &mut App) {
        self.cache.clear();
        self.cache.drain_dropped(None, app);
        #[cfg(target_arch = "wasm32")]
        {
            wasm_fetch::clear_shell(self.shell_id);
            self.wakeup_task = None;
            self.retry_wakeups.clear();
        }
    }

    #[cfg(target_arch = "wasm32")]
    #[allow(clippy::too_many_arguments)]
    fn complete_web_fetch(
        &mut self,
        shell_id: u64,
        key: &'static str,
        generation: u64,
        now_ms: f64,
        result: Result<(Arc<RenderImage>, usize), FetchFailure>,
        window: &mut Window,
        app: &mut App,
    ) {
        if self.shell_id != shell_id {
            if let Ok((image, _)) = result {
                app.drop_image(image, Some(window));
            }
            return;
        }
        if result.is_ok() {
            self.retry_wakeups.remove(key);
        }
        if let Some(rejected) = self.cache.complete_fetch(
            SharedString::from(SCOPE),
            SharedString::from(key),
            generation,
            now_ms,
            result,
        ) {
            app.drop_image(rejected, Some(window));
        }
        self.cache.drain_dropped(Some(window), app);
    }

    #[cfg(target_arch = "wasm32")]
    fn schedule_host_retry(
        &mut self,
        key: &'static str,
        now_ms: f64,
        next_retry_ms: f64,
        shell: &Entity<DesktopShellView>,
        window: &mut Window,
        app: &mut App,
    ) {
        let count = self.retry_wakeups.entry(key).or_insert(0);
        if *count >= MAX_HOST_RETRY_WAKEUPS {
            return;
        }
        if let Some((scheduled_ms, _)) = &self.wakeup_task
            && *scheduled_ms <= next_retry_ms
        {
            return;
        }
        *count = count.saturating_add(1);
        let delay_ms = (next_retry_ms - now_ms).max(1.0).ceil() as u64;
        let weak = shell.downgrade();
        let task = window.spawn(app, async move |cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(delay_ms))
                .await;
            let _ = weak.update(cx, |shell, cx| {
                shell.illustrations.borrow_mut().wakeup_task = None;
                cx.notify();
            });
        });
        self.wakeup_task = Some((next_retry_ms, task));
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn spawn_native_decode(
    bytes: &'static [u8],
    key: &'static str,
    generation: u64,
    shell: &Entity<DesktopShellView>,
    app: &App,
) {
    let decode = app
        .background_executor()
        .spawn(async move { decode_native_png(bytes).map(|image| (image, bytes.len())) });
    let weak = shell.downgrade();
    app.spawn(async move |cx| {
        let result = decode.await;
        let decoded = result.is_ok();
        let _ = weak.update(cx, |shell, cx| {
            let mut illustrations = shell.illustrations.borrow_mut();
            let rejected = illustrations.cache.complete_fetch(
                SharedString::from(SCOPE),
                SharedString::from(key),
                generation,
                shell_clock_ms(shell),
                result,
            );
            illustrations.cache.drain_dropped(None, cx);
            if let Some(rejected) = rejected {
                cx.drop_image(rejected, None);
            } else if decoded {
                cx.notify();
            }
        });
    })
    .detach();
}

/// Configuration for a shared `0.27.5` `EmptyLayout` empty-state view.
pub(crate) struct EmptyLayoutSpec {
    pub(crate) illustration: IllustrationId,
    pub(crate) title: &'static str,
    pub(crate) description: &'static str,
    pub(crate) illustration_snapshot: ui::SnapshotId,
    pub(crate) title_snapshot: ui::SnapshotId,
    pub(crate) description_snapshot: ui::SnapshotId,
    pub(crate) snapshot_parent: ui::SnapshotId,
    pub(crate) actions: Vec<AnyElement>,
}

/// Resolves `(spec.illustration, theme)` on demand through `shell.illustrations` and renders
/// the shared `0.27.5` `EmptyLayout`: illustration, centered title/description, and optional
/// action row (`gap: 16px`, `paddingBottom: 35px`).
pub(crate) fn render_empty_layout(
    spec: EmptyLayoutSpec,
    shell: &Entity<DesktopShellView>,
    palette: DesktopPalette,
    theme: ThemeMode,
    window: &mut Window,
    app: &mut App,
) -> Div {
    let (illustrations, now_ms) = {
        let shell_ref = shell.read(app);
        (shell_ref.illustrations.clone(), shell_clock_ms(shell_ref))
    };
    let image =
        illustrations
            .borrow_mut()
            .resolve(spec.illustration, theme, now_ms, shell, window, app);
    let illustration = render_empty_illustration(
        spec.illustration,
        theme,
        image,
        spec.illustration_snapshot,
        spec.snapshot_parent.clone(),
    );
    let mut root = div()
        .w_full()
        .flex()
        .flex_col()
        .flex_1()
        .min_h_0()
        .items_center()
        .justify_center()
        .gap(px(16.0))
        .pb(px(35.0))
        .child(illustration)
        .child(
            div()
                .flex()
                .flex_col()
                .items_center()
                .child(
                    div()
                        .snapshot(spec.title_snapshot, Some(spec.snapshot_parent.clone()))
                        .snapshot_text(spec.title)
                        .text_size(px(15.0))
                        .line_height(px(24.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(palette.text_primary)
                        .text_align(TextAlign::Center)
                        .mb(px(4.0))
                        .child(spec.title),
                )
                .child(super::max_width(
                    div()
                        .snapshot(spec.description_snapshot, Some(spec.snapshot_parent))
                        .snapshot_text(spec.description)
                        .text_size(px(14.0))
                        .line_height(px(22.0))
                        .font_weight(FontWeight::NORMAL)
                        .text_color(palette.text_secondary)
                        .text_align(TextAlign::Center)
                        .child(spec.description),
                    px(300.0),
                )),
        );
    if !spec.actions.is_empty() {
        root = root.child(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .justify_center()
                .gap(px(16.0))
                .children(spec.actions),
        );
    }
    root
}

/// Renders a `0.27.5` `EmptyLayout` `ActionButton` (`size="large"`, 20 px prefix icon + label).
pub(crate) fn empty_action_button(
    (id, snapshot): (&'static str, ui::SnapshotId),
    parent: ui::SnapshotId,
    icon: icons::IconDef,
    label: &'static str,
    palette: DesktopPalette,
    theme: ThemeMode,
    enabled: bool,
) -> Stateful<Div> {
    let tokens = crate::theme_tokens_for(theme);
    let bg = crate::theme_color(
        tokens,
        "--affine-v2-button-secondary",
        tokens.background_primary,
    );
    let icon_color = if enabled {
        crate::theme_color(tokens, "--affine-v2-icon-primary", tokens.icon)
    } else {
        palette.text_muted
    };
    div()
        .id(id)
        .snapshot(snapshot, Some(parent))
        .snapshot_text(label)
        .flex()
        .flex_shrink(0.0)
        .items_center()
        .justify_center()
        .h(px(32.0))
        .px(px(12.0))
        .gap(px(4.0))
        .rounded(px(8.0))
        .border_1()
        .border_color(palette.border)
        .bg(bg)
        .text_size(px(15.0))
        .line_height(px(24.0))
        .font_weight(FontWeight::MEDIUM)
        .text_color(if enabled {
            palette.text_primary
        } else {
            palette.text_muted
        })
        .child(
            svg()
                .data(icon.svg.as_bytes())
                .size(px(20.0))
                .flex_shrink(0.0)
                .text_color(icon_color),
        )
        .child(div().px(px(4.0)).child(label))
        .when(enabled, |b| {
            b.tab_stop(true)
                .cursor_pointer()
                .hover(move |s| s.bg(palette.hover_overlay))
        })
        .when(!enabled, |b| b.opacity(0.55))
}

/// Renders an empty-state illustration container with locked `300 × 220` / `300 × 220.5` logical
/// dimensions so loading, offline, and failed states produce zero vertical layout shift.
fn render_empty_illustration(
    id: IllustrationId,
    theme: ThemeMode,
    image: Option<Arc<RenderImage>>,
    snapshot_id: ui::SnapshotId,
    parent: ui::SnapshotId,
) -> Div {
    let asset = illustration_asset(id, theme);
    let mut box_el = div()
        .w(px(asset.logical_width))
        .h(px(asset.logical_height))
        .flex_shrink(0.0)
        .snapshot(snapshot_id, Some(parent));
    box_el.style().max_size.width = Some(ui::relative(1.0).into());
    if let Some(image) = image {
        box_el = box_el.child(
            ui::img(ui::ImageSource::Render(image))
                .w_full()
                .h_full()
                .object_fit(ObjectFit::Contain),
        );
    }
    box_el
}

#[cfg(not(target_family = "wasm"))]
fn decode_native_png(bytes: &[u8]) -> Result<Arc<RenderImage>, FetchFailure> {
    let mut rgba = image::load_from_memory_with_format(bytes, image::ImageFormat::Png)
        .map_err(|_| FetchFailure::Invalid)?
        .into_rgba8();
    for pixel in rgba.pixels_mut() {
        pixel.0.swap(0, 2);
    }
    Ok(Arc::new(RenderImage::new([image::Frame::new(rgba)])))
}

#[cfg(target_arch = "wasm32")]
mod wasm_fetch {
    use std::cell::RefCell;

    use ui::{App, AppContext as _, Entity, Window};
    use ui_kit::raster_cache::FetchFailure;
    use wasm_bindgen::prelude::wasm_bindgen;

    use super::{PendingFetchRegistry, classify_http_status, shell_clock_ms};
    use crate::workbench::DesktopShellView;

    type Callback = Box<dyn FnOnce(u16, Vec<u8>)>;

    thread_local! {
        static PENDING: RefCell<PendingFetchRegistry<Callback>> =
            RefCell::new(PendingFetchRegistry::default());
    }

    #[wasm_bindgen]
    extern "C" {
        #[wasm_bindgen(js_namespace = globalThis, js_name = __affineFetchIllustration, catch)]
        fn host_fetch_illustration(key: &str, request_id: u64)
        -> Result<(), wasm_bindgen::JsValue>;
    }

    pub(super) fn start(
        shell_id: u64,
        key: &'static str,
        generation: u64,
        shell: &Entity<DesktopShellView>,
        window: &mut Window,
        app: &mut App,
    ) -> Result<(), ()> {
        let weak = shell.downgrade();
        let window_handle = window.window_handle();
        let mut async_app = app.to_async();
        let request_id = PENDING.with(|pending| {
            pending.borrow_mut().register(
                shell_id,
                key,
                generation,
                Box::new(move |status, bytes| {
                    let _ = async_app.update_window(window_handle, |_, window, app| {
                        let weak_done = weak.clone();
                        window
                            .spawn(app, async move |cx| {
                                let result = match classify_http_status(status) {
                                    Ok(()) => {
                                        let len = bytes.len();
                                        ui::web::image_decode::decode_web_image(&bytes, "image/png")
                                            .await
                                            .map(|img| (img, len))
                                            .map_err(|_| FetchFailure::Invalid)
                                    }
                                    Err(err) => Err(err),
                                };
                                let _ = cx.update(|window, app| {
                                    let _ = weak_done.update(app, |shell, cx| {
                                        let now_ms = shell_clock_ms(shell);
                                        shell.illustrations.borrow_mut().complete_web_fetch(
                                            shell_id, key, generation, now_ms, result, window, cx,
                                        );
                                        cx.notify();
                                    });
                                });
                            })
                            .detach();
                    });
                }),
            )
        });
        if host_fetch_illustration(key, request_id).is_err() {
            PENDING.with(|pending| pending.borrow_mut().cancel(request_id));
            return Err(());
        }
        Ok(())
    }

    pub(super) fn clear_shell(shell_id: u64) {
        PENDING.with(|pending| pending.borrow_mut().clear_shell(shell_id));
    }

    #[wasm_bindgen]
    pub fn complete_web_desktop_illustration(
        key: &str,
        request_id: u64,
        status: u16,
        bytes: &[u8],
    ) {
        let entry = PENDING.with(|pending| pending.borrow_mut().take(request_id, key));
        if let Some(entry) = entry {
            (entry.payload)(status, bytes.to_vec());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn native_decode_deduplicates_and_only_notifies_for_current_images() {
        use std::{cell::Cell, rc::Rc};

        use crate::{DesktopAppState, editor_host::tests::open_test_shell};

        let theme = ThemeMode::Light;
        let id = IllustrationId::CollectionList;
        let scope = SharedString::from(SCOPE);
        let asset = illustration_asset(id, theme);
        let key = SharedString::from(asset.key);
        let state = DesktopAppState::seed_showcase(theme, "2026-12-05");
        let (platform, app, window, _) = open_test_shell(state, 1280, 800);
        platform.run_until_parked();

        let notifications = Rc::new(Cell::new(0));
        let count = notifications.clone();
        let _observer = app
            .update(|app| {
                window.update(app, |_, _, cx| {
                    let entity = cx.entity();
                    App::observe(cx, &entity, move |_, _| count.set(count.get() + 1))
                })
            })
            .unwrap();

        for (clear_scope, invalid_png, expected_notifications) in
            [(true, false, 0), (false, true, 0), (false, false, 1)]
        {
            app.update(|app| {
                window.update(app, |shell, window, cx| {
                    let now_ms = shell_clock_ms(shell);
                    let entity = cx.entity();
                    let mut illustrations = shell.illustrations.borrow_mut();
                    illustrations.clear(cx);

                    if invalid_png {
                        let FetchDirective::Start(generation) =
                            illustrations
                                .cache
                                .begin_fetch(scope.clone(), key.clone(), now_ms)
                        else {
                            panic!("the cleared cache must start a request");
                        };
                        spawn_native_decode(b"invalid PNG", asset.key, generation, &entity, cx);
                    } else {
                        assert!(
                            illustrations
                                .resolve(id, theme, now_ms, &entity, window, cx)
                                .is_none()
                        );
                    }
                    assert!(matches!(
                        illustrations
                            .cache
                            .begin_fetch(scope.clone(), key.clone(), now_ms),
                        FetchDirective::InFlight
                    ));
                    assert!(
                        illustrations
                            .resolve(id, theme, now_ms, &entity, window, cx)
                            .is_none()
                    );
                    if clear_scope {
                        illustrations.cache.clear_scope(&scope);
                    }
                })
            })
            .unwrap();
            assert_eq!(notifications.get(), 0);

            platform.run_until_parked();
            assert_eq!(notifications.replace(0), expected_notifications);
            app.update(|app| {
                window.update(app, |shell, _, _| {
                    let now_ms = shell_clock_ms(shell);
                    let mut illustrations = shell.illustrations.borrow_mut();
                    let directive =
                        illustrations
                            .cache
                            .begin_fetch(scope.clone(), key.clone(), now_ms);
                    match (clear_scope, invalid_png, directive) {
                        (true, false, FetchDirective::Start(_)) => {}
                        (false, true, FetchDirective::BackoffUntil(retry_ms)) => {
                            assert_eq!(retry_ms, now_ms + 300_000.0);
                            assert!(matches!(
                                illustrations.cache.begin_fetch(
                                    scope.clone(),
                                    key.clone(),
                                    retry_ms
                                ),
                                FetchDirective::Start(_)
                            ));
                        }
                        (false, false, FetchDirective::Hit(image)) => {
                            assert_eq!(image.size(0).width.0 as u32, asset.pixel_width);
                            assert_eq!(image.size(0).height.0 as u32, asset.pixel_height);
                        }
                        (_, _, directive) => panic!("unexpected cache state: {directive:?}"),
                    }
                })
            })
            .unwrap();
        }
    }

    #[cfg(not(target_family = "wasm"))]
    #[test]
    fn native_png_decode_succeeds_for_all_ten_illustrations() {
        for asset in ui_tokens::illustrations::ALL_ILLUSTRATIONS {
            let bytes = ui_tokens::illustrations::bundled_illustration_bytes(asset.id, asset.theme);
            let image = decode_native_png(bytes).expect("decode bundled PNG");
            let size = image.size(0);
            assert_eq!(
                size.width.0 as u32, asset.pixel_width,
                "{}",
                asset.file_name
            );
            assert_eq!(
                size.height.0 as u32, asset.pixel_height,
                "{}",
                asset.file_name
            );
        }
    }

    #[test]
    fn reopened_shell_does_not_collide_with_closed_shell_out_of_order_completion() {
        let mut registry = PendingFetchRegistry::<&'static str>::default();
        let mut shell_a = IllustrationCache::default();
        let mut shell_b = IllustrationCache::default();
        assert_ne!(shell_a.shell_id, shell_b.shell_id);

        let scope = SharedString::from(SCOPE);
        let key = SharedString::from("collection-list.light");
        let FetchDirective::Start(gen_a) =
            shell_a.cache.begin_fetch(scope.clone(), key.clone(), 0.0)
        else {
            panic!("shell A must start fetch");
        };
        let req_a = registry.register(shell_a.shell_id, "collection-list.light", gen_a, "A");

        // Close shell A -> clears its cache and deregisters all its in-flight tokens.
        shell_a.cache.clear();
        registry.clear_shell(shell_a.shell_id);

        // Reopen shell B -> starts generation 1 for the exact same key.
        let FetchDirective::Start(gen_b) =
            shell_b.cache.begin_fetch(scope.clone(), key.clone(), 10.0)
        else {
            panic!("shell B must start fetch");
        };
        assert_eq!(gen_a, gen_b, "both shells start at generation 1");
        let req_b = registry.register(shell_b.shell_id, "collection-list.light", gen_b, "B");
        assert_ne!(req_a, req_b, "monotonic request_id prevents collision");

        // Late out-of-order completion from shell A is idempotently dropped.
        assert!(registry.take(req_a, "collection-list.light").is_none());
        assert!(matches!(
            shell_b.cache.begin_fetch(scope.clone(), key.clone(), 20.0),
            FetchDirective::InFlight
        ));

        // Shell B's own completion matches its token and settles cleanly.
        let entry_b = registry
            .take(req_b, "collection-list.light")
            .expect("shell B token must remain registered");
        assert_eq!(entry_b.shell_id, shell_b.shell_id);
        assert_eq!(entry_b.generation, gen_b);
        assert_eq!(entry_b.payload, "B");
    }

    #[test]
    fn sync_bridge_error_and_timeout_transition_out_of_in_flight_to_raster_cache_backoff() {
        let mut registry = PendingFetchRegistry::<()>::default();
        let mut shell = IllustrationCache::default();
        let scope = SharedString::from(SCOPE);
        let key = SharedString::from("tag-list.dark");

        // 1. Synchronous bridge failure (missing __affineFetchIllustration / sync throw):
        //    deregister token and settle directly as Transient -> 15 s backoff, never stuck InFlight.
        let FetchDirective::Start(gen1) = shell.cache.begin_fetch(scope.clone(), key.clone(), 0.0)
        else {
            panic!("initial fetch must start");
        };
        let req1 = registry.register(shell.shell_id, "tag-list.dark", gen1, ());
        registry.cancel(req1);
        assert!(registry.take(req1, "tag-list.dark").is_none());
        let _ = shell.cache.complete_fetch(
            scope.clone(),
            key.clone(),
            gen1,
            0.0,
            Err(FetchFailure::Transient),
        );
        match shell.cache.begin_fetch(scope.clone(), key.clone(), 100.0) {
            FetchDirective::BackoffUntil(next_ms) => {
                assert_eq!(next_ms, 15_000.0, "must preserve 15 s raster_cache backoff");
            }
            other => panic!("expected BackoffUntil(15s), got {other:?}"),
        }

        // 2. After 15 s backoff expires, a request timeout (HTTP status 0 -> Transient)
        //    advances to 60 s backoff without mutating raster_cache policy.
        let FetchDirective::Start(gen2) =
            shell
                .cache
                .begin_fetch(scope.clone(), key.clone(), 15_000.0)
        else {
            panic!("retry after 15 s must start");
        };
        let req2 = registry.register(shell.shell_id, "tag-list.dark", gen2, ());
        let entry2 = registry
            .take(req2, "tag-list.dark")
            .expect("timeout callback must resolve registered token");
        let failure = classify_http_status(0).expect_err("status 0 must be Transient");
        assert_eq!(failure, FetchFailure::Transient);
        let _ = shell.cache.complete_fetch(
            scope.clone(),
            key.clone(),
            entry2.generation,
            15_000.0,
            Err(failure),
        );
        match shell.cache.begin_fetch(scope, key, 15_500.0) {
            FetchDirective::BackoffUntil(next_ms) => {
                assert_eq!(next_ms, 75_000.0, "must preserve 60 s second backoff step");
            }
            other => panic!("expected BackoffUntil(75s), got {other:?}"),
        }

        assert_eq!(classify_http_status(404), Err(FetchFailure::NotFound));
        assert_eq!(classify_http_status(410), Err(FetchFailure::Gone));
        assert_eq!(classify_http_status(200), Ok(()));
    }
}
