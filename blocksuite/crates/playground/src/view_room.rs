use std::sync::Arc;

use blocksuite_playground_doc::awareness::{AwarenessPayload, TextRangePoint, TextSelectionState};
use ui::prelude::*;

use crate::{
    block_flow::{RemotePoint, RemotePresence, RemoteSelection},
    room_client::{RoomCommand, RoomLink},
    theme::Palette,
};

#[cfg(any(not(target_arch = "wasm32"), feature = "standalone-web"))]
use {
    crate::{
        block_flow::ImageSlot,
        room_client::{RoomEffects, RoomEvent, RoomProtocol, RoomStatus},
    },
    blocksuite_editor::i18n::{self, Key},
    std::time::Duration,
};

use super::*;

/// Images whose blob is still missing after this many fetches show as unavailable.
#[cfg(any(not(target_arch = "wasm32"), feature = "standalone-web"))]
const BLOB_MISSES_SHOWN_UNAVAILABLE: u32 = 3;
/// Longest wait between two fetches of a blob the relay does not have yet.
#[cfg(any(not(target_arch = "wasm32"), feature = "standalone-web"))]
const BLOB_RETRY_MAX_MS: u64 = 4_000;

/// Wait before fetching a blob again after `misses` consecutive misses: 500 ms, doubling
/// up to [`BLOB_RETRY_MAX_MS`].
#[cfg(any(not(target_arch = "wasm32"), feature = "standalone-web"))]
pub(crate) fn blob_retry_backoff_ms(misses: u32) -> u64 {
    (250_u64 << misses.clamp(1, 5)).min(BLOB_RETRY_MAX_MS)
}

/// Fetch of a room blob the page references but the document state does not hold yet.
/// It is retried for as long as the page references the blob: an uploader writes the
/// `sourceId` into the document before its upload finishes, and the relay announces no
/// completed upload.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct BlobFetchState {
    pub(crate) in_flight: bool,
    /// Consecutive fetches that found no blob.
    pub(crate) misses: u32,
    /// Scheduler time of the next fetch, once none is in flight.
    pub(crate) next_retry_ms: u64,
}

/// Upload of a content-addressed blob referenced by a locally inserted image or attachment.
/// Kept until the relay confirms storage (`2xx`), retrying on scheduler backoff or reconnect
/// so transient `503` / network drops never strand remote peers on a missing `sourceId`.
#[derive(Clone, Debug)]
#[cfg_attr(
    all(target_arch = "wasm32", not(feature = "standalone-web")),
    allow(
        dead_code,
        reason = "The standalone transport reads upload retry state."
    )
)]
pub(crate) struct BlobUploadState {
    pub(crate) bytes: Arc<Vec<u8>>,
    pub(crate) in_flight: bool,
    pub(crate) failures: u32,
    pub(crate) next_retry_ms: u64,
}

pub(crate) use crate::media_picker::PendingMediaPick;
pub use crate::media_picker::register_platform_file_pickers;
#[cfg(test)]
pub(crate) use crate::media_picker::{PickedFileError, read_picked_file_bounded};

pub(crate) struct RoomRuntime {
    #[cfg(any(not(target_arch = "wasm32"), feature = "standalone-web"))]
    pub(crate) config: RoomConfig,
    #[cfg(any(not(target_arch = "wasm32"), feature = "standalone-web"))]
    pub(crate) protocol: RoomProtocol,
    pub(crate) link: RoomLink,
    #[cfg(any(not(target_arch = "wasm32"), feature = "standalone-web"))]
    pub(crate) error: Option<String>,
}

#[cfg(any(not(target_arch = "wasm32"), feature = "standalone-web"))]
impl RoomRuntime {
    pub(crate) fn start(
        config: RoomConfig,
        tasks: &mut Vec<Task<()>>,
        cx: &mut Context<PlaygroundView>,
    ) -> blocksuite_playground_doc::DocResult<(DocState, Self)> {
        let state = DocState::new(&config.room, fresh_client_id())?;
        let link = room_client::connect(config.clone());
        let events = link.events().clone();
        tasks.push(cx.spawn(async move |this, cx| {
            while let Ok(event) = events.recv().await {
                if this
                    .update(cx, |this, cx| this.handle_room_event(event, cx))
                    .is_err()
                {
                    break;
                }
            }
        }));
        tasks.push(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                if this.update(cx, |this, cx| this.tick_room(cx)).is_err() {
                    break;
                }
            }
        }));
        let runtime = Self {
            protocol: RoomProtocol::new(config.room.clone()),
            config,
            link,
            error: None,
        };
        Ok((state, runtime))
    }

    pub(crate) fn status_text(&self, locale: ui_i18n::Locale) -> (String, String) {
        let name = &self.config.room;
        let status = self.protocol.status();
        let headline = match status {
            RoomStatus::Connecting => i18n::editor_room_status_connecting(locale, name),
            RoomStatus::Syncing { .. } => i18n::editor_room_status_syncing(locale, name),
            RoomStatus::Live => i18n::editor_room_status_no_page(locale, name),
            RoomStatus::Offline(_) => i18n::editor_room_status_offline(locale, name),
        };
        let detail = match (status, &self.error) {
            (_, Some(error)) => error.clone(),
            (RoomStatus::Offline(reason), None) => reason,
            (RoomStatus::Live, None) => Key::EditorRoomStatusNoPageDetail.t(locale).to_string(),
            _ => self.config.ws_url.clone(),
        };
        (headline, detail)
    }
}

impl PlaygroundView {
    /// Connection state of the live room, `None` for the showcase document.
    #[cfg(any(not(target_arch = "wasm32"), feature = "standalone-web"))]
    pub fn room_status(&self) -> Option<RoomStatus> {
        self.room.as_ref().map(|room| room.protocol.status())
    }

    /// Handle every room event already delivered by the transport; returns how many.
    ///
    /// The view also handles events as they arrive on its own; hosts that step the
    /// application manually call this to apply what is queued right now.
    #[cfg(any(not(target_arch = "wasm32"), feature = "standalone-web"))]
    pub fn pump_room(&mut self, cx: &mut Context<Self>) -> usize {
        let Some(events) = self.room.as_ref().map(|room| room.link.events().clone()) else {
            return 0;
        };
        let mut handled = 0;
        while let Ok(event) = events.try_recv() {
            self.handle_room_event(event, cx);
            handled += 1;
        }
        handled
    }

    pub(crate) fn now_ms(&self, cx: &Context<Self>) -> f64 {
        cx.background_executor()
            .now()
            .saturating_duration_since(self.origin_time)
            .as_secs_f64()
            * 1000.0
    }

    /// Override the host calendar clock `(utc_epoch_ms, utc_offset_minutes)` used by user-facing
    /// date insertion actions (such as KeyboardToolbar `Today` / `Yesterday` / `Tomorrow` / `Now`).
    pub fn set_calendar_clock(&mut self, clock: Option<crate::CalendarClockFn>) {
        self.calendar_clock = clock;
        if let Some(ref f) = self.calendar_clock {
            self.flow.database_state.clock_ms = f().0;
            self.env_rev += 1;
        }
    }

    /// Enqueue a content-addressed blob for room upload and retain it until the relay confirms
    /// `2xx` storage, retrying on scheduler backoff or reconnect after transient failures.
    pub(crate) fn queue_blob_upload(
        &mut self,
        source_id: String,
        bytes: Arc<Vec<u8>>,
        cx: &Context<Self>,
    ) {
        let now_ms = self.now_ms(cx) as u64;
        let in_flight = if let Some(room) = &self.room {
            room.link.send(RoomCommand::UploadBlob {
                source_id: source_id.clone(),
                bytes: bytes.clone(),
            });
            true
        } else {
            false
        };
        self.blob_uploads.insert(
            source_id,
            BlobUploadState {
                bytes,
                in_flight,
                failures: 0,
                next_retry_ms: now_ms,
            },
        );
    }

    /// Returns `(utc_epoch_ms, utc_offset_minutes)` from the configured override or host clock.
    pub(crate) fn local_calendar_now(&self, _cx: &Context<Self>) -> (i64, i32) {
        self.local_calendar_clock()
    }

    /// Returns a self-contained `utc_ms -> utc_offset_minutes` resolver that evaluates DST rules
    /// at the given timestamp (via override, `js_sys::Date` on Wasm, or IANA tzdb on native).
    pub(crate) fn utc_offset_resolver(&self) -> impl Fn(i64) -> i32 + 'static {
        let custom_at = self.calendar_offset_at.clone();
        let custom_clock = self.calendar_clock.clone();
        move |utc_ms: i64| {
            if let Some(at) = &custom_at {
                return at(utc_ms);
            }
            if let Some(clock) = &custom_clock {
                return clock().1;
            }
            #[cfg(target_family = "wasm")]
            {
                let d = js_sys::Date::new(&wasm_bindgen::JsValue::from_f64(utc_ms as f64));
                let off = d.get_timezone_offset();
                if off.is_finite() {
                    -(off.round() as i32)
                } else {
                    0
                }
            }
            #[cfg(not(target_family = "wasm"))]
            {
                jiff::Timestamp::from_millisecond(utc_ms)
                    .ok()
                    .map(|ts| jiff::tz::TimeZone::system().to_offset(ts).seconds() / 60)
                    .unwrap_or(0)
            }
        }
    }

    /// Override per-timestamp UTC offset resolution (e.g. for deterministic cross-DST tests).
    pub fn set_calendar_offset_at(
        &mut self,
        resolver: impl Fn(i64) -> i32 + 'static,
        cx: &mut Context<Self>,
    ) {
        self.calendar_offset_at = Some(std::rc::Rc::new(resolver));
        self.env_rev += 1;
        cx.notify();
    }

    /// Override per-timestamp UTC offset resolution using a named IANA timezone (e.g. `"America/New_York"`).
    #[cfg(not(target_family = "wasm"))]
    pub fn set_calendar_timezone_iana(
        &mut self,
        iana: &str,
        cx: &mut Context<Self>,
    ) -> anyhow::Result<()> {
        let tz = jiff::tz::TimeZone::get(iana)?;
        self.set_calendar_offset_at(
            move |utc_ms| {
                jiff::Timestamp::from_millisecond(utc_ms)
                    .ok()
                    .map(|ts| tz.to_offset(ts).seconds() / 60)
                    .unwrap_or(0)
            },
            cx,
        );
        Ok(())
    }

    pub(crate) fn local_calendar_clock(&self) -> (i64, i32) {
        if let Some(clock) = &self.calendar_clock {
            return clock();
        }
        #[cfg(target_family = "wasm")]
        let (utc_ms, offset_min) = {
            let d = js_sys::Date::new_0();
            (
                d.get_time().round() as i64,
                -(d.get_timezone_offset().round() as i32),
            )
        };
        #[cfg(not(target_family = "wasm"))]
        let (utc_ms, offset_min) = {
            let ms = ui::system_now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_millis() as i64)
                .unwrap_or(0);
            let off = jiff::Timestamp::from_millisecond(ms)
                .ok()
                .map(|ts| jiff::tz::TimeZone::system().to_offset(ts).seconds() / 60)
                .unwrap_or(0);
            (ms, off)
        };
        (utc_ms, offset_min)
    }

    #[cfg(any(not(target_arch = "wasm32"), feature = "standalone-web"))]
    pub(crate) fn handle_room_event(&mut self, event: RoomEvent, cx: &mut Context<Self>) {
        let now_ms = self.now_ms(cx) as u64;
        let Some(room) = self.room.as_mut() else {
            return;
        };
        let mut blob_arrived = false;
        let opened = matches!(event, RoomEvent::Opened);
        let effects = match event {
            RoomEvent::Opened => {
                let effects = room.protocol.on_open(&mut self.state, now_ms);
                // A fresh connection retries every pending upload and missing blob right away.
                for (source_id, upload) in &mut self.blob_uploads {
                    upload.failures = 0;
                    upload.next_retry_ms = now_ms;
                    if !upload.in_flight {
                        upload.in_flight = true;
                        room.link.send(RoomCommand::UploadBlob {
                            source_id: source_id.clone(),
                            bytes: upload.bytes.clone(),
                        });
                    }
                }
                for (source_id, fetch) in &mut self.blob_fetches {
                    fetch.misses = 0;
                    fetch.next_retry_ms = now_ms;
                    if !fetch.in_flight {
                        fetch.in_flight = true;
                        room.link.send(RoomCommand::FetchBlob(source_id.clone()));
                    }
                    if matches!(self.images.get(source_id), Some(ImageSlot::Unavailable)) {
                        self.images
                            .insert(source_id.clone(), ImageSlot::Loading(None));
                    }
                }
                effects
            }
            RoomEvent::Frame(frame) => room.protocol.on_frame(&mut self.state, &frame, now_ms),
            RoomEvent::Closed(reason) => Ok(room.protocol.on_close(reason)),
            RoomEvent::Blob {
                source_id,
                bytes: Some(bytes),
            } => {
                // Keep late bytes for later use. Decode only if the current view needs the source.
                self.blob_fetches.remove(&source_id);
                let kinds = self.audio.blob_ref_kinds_for(&source_id);
                let same_bytes = self
                    .state
                    .blobs
                    .get(&source_id)
                    .is_some_and(|existing| existing.as_slice() == bytes.as_slice());
                let bytes = Arc::new(bytes);
                self.state.blobs.insert(source_id.clone(), bytes.clone());
                if kinds.by_audio {
                    if same_bytes {
                        self.audio.set_host_blob_status(
                            source_id.clone(),
                            crate::overlays::AudioHostBlobStatus::Ready,
                        );
                    } else {
                        self.audio.on_blob_changed(
                            &source_id,
                            crate::overlays::AudioHostBlobStatus::Ready,
                        );
                    }
                }
                if kinds.by_image {
                    self.images.decode_into_slot(source_id, &bytes);
                }
                blob_arrived = true;
                Ok(RoomEffects::default())
            }
            RoomEvent::Blob {
                source_id,
                bytes: None,
            } => {
                if let Some(fetch) = self.blob_fetches.get_mut(&source_id) {
                    fetch.in_flight = false;
                    fetch.misses = fetch.misses.saturating_add(1);
                    fetch.next_retry_ms =
                        now_ms.saturating_add(blob_retry_backoff_ms(fetch.misses));
                    // The frame says so after a few misses; the fetch keeps retrying.
                    if fetch.misses >= BLOB_MISSES_SHOWN_UNAVAILABLE {
                        let kinds = self.audio.blob_ref_kinds_for(&source_id);
                        let track_image = !(kinds.by_audio && !kinds.by_image);
                        if kinds.by_audio {
                            self.audio.on_blob_changed(
                                &source_id,
                                crate::overlays::AudioHostBlobStatus::Missing,
                            );
                        }
                        if track_image
                            && !matches!(self.images.get(&source_id), Some(ImageSlot::Unavailable))
                        {
                            self.images.insert(source_id, ImageSlot::Unavailable);
                        }
                    }
                }
                Ok(RoomEffects::default())
            }
            RoomEvent::BlobUploaded { source_id, ok } => {
                if ok {
                    self.blob_uploads.remove(&source_id);
                } else if let Some(upload) = self.blob_uploads.get_mut(&source_id) {
                    upload.in_flight = false;
                    upload.failures = upload.failures.saturating_add(1);
                    upload.next_retry_ms =
                        now_ms.saturating_add(blob_retry_backoff_ms(upload.failures));
                }
                Ok(RoomEffects::default())
            }
        };
        match effects {
            Ok(effects) => {
                if let Some(error) = effects.error {
                    room.error = Some(error);
                } else if opened || effects.doc_changed {
                    room.error = None;
                }
                for frame in effects.outbound {
                    room.link.send(RoomCommand::Send(frame));
                }
                if effects.doc_changed {
                    self.apply_remote_doc_changed(cx);
                }
            }
            Err(err) => room.error = Some(err.to_string()),
        }
        if blob_arrived {
            let pdf_attachments = self.active_pdf_attachments();
            self.refresh_pdf_previews(&pdf_attachments);
            self.refresh_pdf_viewer_pages();
        }
        cx.notify();
    }

    /// Refresh the document after a remote update, resolving relative selection positions
    /// before pruning so a peer edit that shortens the active block keeps an in-flight
    /// IME composition alive.
    pub(crate) fn apply_remote_doc_changed(&mut self, cx: &mut Context<Self>) {
        self.capture_reading_anchor();
        self.refresh_document();
        self.resolve_remote_selection(cx);
    }

    #[cfg(any(not(target_arch = "wasm32"), feature = "standalone-web"))]
    pub(crate) fn tick_room(&mut self, cx: &mut Context<Self>) {
        let now_ms = self.now_ms(cx) as u64;
        let Some(room) = self.room.as_mut() else {
            return;
        };
        if let Ok(effects) = room.protocol.tick(&mut self.state, now_ms) {
            for frame in effects.outbound {
                room.link.send(RoomCommand::Send(frame));
            }
            if effects.awareness_changed {
                cx.notify();
            }
        }
        // Retry unconfirmed blob uploads and missing blob fetches once their backoff ran out,
        // unless the room is offline.
        if !matches!(room.protocol.status(), RoomStatus::Offline(_)) {
            for (source_id, upload) in &mut self.blob_uploads {
                if !upload.in_flight && now_ms >= upload.next_retry_ms {
                    upload.in_flight = true;
                    room.link.send(RoomCommand::UploadBlob {
                        source_id: source_id.clone(),
                        bytes: upload.bytes.clone(),
                    });
                }
            }
            for (source_id, fetch) in &mut self.blob_fetches {
                if !fetch.in_flight && now_ms >= fetch.next_retry_ms {
                    fetch.in_flight = true;
                    room.link.send(RoomCommand::FetchBlob(source_id.clone()));
                }
            }
        }
    }

    pub(crate) fn remote_awareness(&self) -> impl Iterator<Item = (u64, &AwarenessPayload)> {
        let room = &self.state.awareness;
        room.active_remote_clients()
            .into_iter()
            .filter_map(|id| room.get_payload_ref(id).map(|payload| (id, payload)))
            .chain(
                self.embedded_remote_awareness()
                    .iter()
                    .map(|(id, payload)| (*id, payload)),
            )
    }

    pub(crate) fn remote_awareness_color(
        &self,
        client_id: u64,
        color: &str,
        palette: &Palette,
    ) -> ui::Hsla {
        Self::resolve_presence_color(self.theme, client_id, color).unwrap_or(palette.brand)
    }

    /// Resolve the color sent by a peer, or use its client ID to choose a color.
    pub fn resolve_presence_color(
        theme: PlaygroundTheme,
        client_id: u64,
        color: &str,
    ) -> Option<ui::Hsla> {
        theme
            .css_color(color)
            .or_else(|| theme.css_var(presence_color_token(client_id)))
    }

    /// Choose black or white initials for the visible avatar fill.
    pub fn presence_initial_color(fill: ui::Hsla, background: ui::Hsla) -> ui::Hsla {
        let fill = ui::Rgba::from(background).blend(fill.into());
        let linear = |channel: f32| {
            if channel <= 0.04045 {
                channel / 12.92
            } else {
                ((channel + 0.055) / 1.055).powf(2.4)
            }
        };
        let luminance = 0.2126 * linear(fill.r) + 0.7152 * linear(fill.g) + 0.0722 * linear(fill.b);
        if luminance >= 0.179 {
            ui::black()
        } else {
            ui::white()
        }
    }

    /// Remote collaborators of the shown page, ordered by client id.
    pub(crate) fn remote_presences(&self, palette: &Palette) -> Vec<RemotePresence> {
        let Some(page_id) = self.page_id.as_deref() else {
            return Vec::new();
        };
        self.remote_awareness()
            .map(|(client_id, payload)| {
                let blocks = payload
                    .page_selections(page_id)
                    .filter(|selection| {
                        selection.get("type").and_then(serde_json::Value::as_str) == Some("block")
                    })
                    .filter_map(|selection| selection.get("blockId")?.as_str().map(str::to_owned))
                    .collect();
                RemotePresence {
                    client_id,
                    name: payload.user.name.clone(),
                    color: self.remote_awareness_color(client_id, &payload.color, palette),
                    selection: Self::text_selection(payload, page_id),
                    blocks,
                }
            })
            .collect()
    }

    fn text_selection(payload: &AwarenessPayload, page_id: &str) -> Option<RemoteSelection> {
        let selection = payload
            .page_selections(page_id)
            .filter(|value| value.get("type").and_then(serde_json::Value::as_str) == Some("text"))
            .find_map(|value| serde_json::from_value::<TextSelectionState>(value.clone()).ok())?;
        let remote_point = |point: TextRangePoint| RemotePoint {
            block_id: point.block_id,
            index: usize::try_from(point.index).unwrap_or(usize::MAX),
            length: usize::try_from(point.length).unwrap_or(0),
        };
        Some(RemoteSelection {
            from: remote_point(selection.from),
            to: selection.to.map(remote_point),
            reverse: selection.reverse.unwrap_or(false),
        })
    }
}

pub(crate) fn presence_color_token(client_id: u64) -> &'static str {
    const COLORS: [&str; 8] = [
        "--affine-multi-players-purple",
        "--affine-multi-players-magenta",
        "--affine-multi-players-red",
        "--affine-multi-players-orange",
        "--affine-multi-players-green",
        "--affine-multi-players-blue",
        "--affine-multi-players-brown",
        "--affine-multi-players-grey",
    ];
    COLORS[(client_id % COLORS.len() as u64) as usize]
}

#[cfg(target_family = "wasm")]
pub(crate) fn web_is_touch_modality(window: &web_sys::Window, viewport_width: f32) -> bool {
    use wasm_bindgen::JsCast as _;
    let coarse = js_sys::Reflect::get(window, &"matchMedia".into())
        .ok()
        .and_then(|v| v.dyn_into::<js_sys::Function>().ok())
        .and_then(|f| f.call1(window, &"(pointer: coarse)".into()).ok())
        .and_then(|mql| js_sys::Reflect::get(&mql, &"matches".into()).ok())
        .and_then(|b| b.as_bool())
        .unwrap_or(false);
    if coarse {
        return true;
    }
    let max_touch_points = js_sys::Reflect::get(window, &"navigator".into())
        .ok()
        .and_then(|nav| js_sys::Reflect::get(&nav, &"maxTouchPoints".into()).ok())
        .and_then(|n| n.as_f64())
        .unwrap_or(0.0);
    max_touch_points > 0.0 && viewport_width < 768.0
}

#[cfg(all(target_family = "wasm", feature = "standalone-web"))]
fn web_options() -> (PlaygroundOptions, Option<PlaygroundTheme>) {
    let mut options = PlaygroundOptions::default();
    let Some(window) = web_sys::window() else {
        return (options, None);
    };
    let inner_w = window
        .inner_width()
        .ok()
        .and_then(|v| v.as_f64())
        .unwrap_or(1280.0) as f32;
    if web_is_touch_modality(&window, inner_w) {
        options.pointer_kind = crate::PointerKind::Touch;
    }
    let location = window.location();
    let Some(params) = location
        .search()
        .ok()
        .and_then(|search| web_sys::UrlSearchParams::new_with_str(&search).ok())
    else {
        return (options, None);
    };
    let theme_override = params.get("theme").and_then(|v| PlaygroundTheme::parse(&v));
    if let Some(mode) = params.get("mode").and_then(|v| PlaygroundMode::parse(&v)) {
        options.mode = mode;
    }
    if params
        .get("mobile")
        .is_some_and(|v| matches!(v.as_str(), "1" | "true"))
    {
        let caps = EditorCapabilities::for_form_factor(FormFactor::Phone);
        options.pointer_kind = caps.pointer_kind;
        options.form_factor = caps.form_factor;
        options.page_readonly = caps.page_readonly;
        options.edgeless_readonly = caps.edgeless_readonly;
        options.database_readonly = caps.database_readonly;
    }
    if params
        .get("edgeless_readonly")
        .is_some_and(|v| matches!(v.as_str(), "1" | "true"))
    {
        options.edgeless_readonly = true;
    }
    if let Some(room) = params.get("room").filter(|room| !room.is_empty()) {
        // `?ws=` names the relay; without it the page's own origin serves the room.
        let relay = params.get("ws").filter(|ws| !ws.is_empty()).or_else(|| {
            let protocol = location.protocol().ok()?;
            let host = location.host().ok()?;
            let scheme = if protocol == "https:" { "wss" } else { "ws" };
            Some(format!("{scheme}://{host}"))
        });
        options.room = Some(RoomConfig::new(&room, relay.as_deref()));
    }
    (options, theme_override)
}

#[cfg(target_family = "wasm")]
#[wasm_bindgen::prelude::wasm_bindgen(start)]
pub fn install_panic_hook() {
    console_error_panic_hook::set_once();
}

/// Validates and queues one font for the window that [`wasm_main`] opens.
///
/// The page fetches the fonts from its static font assets, which the preview
/// workers share through the browser HTTP cache, and calls this once per font
/// before [`wasm_main`]. Data with zero usable font faces throws.
#[cfg(all(target_family = "wasm", feature = "standalone-web"))]
#[wasm_bindgen::prelude::wasm_bindgen]
pub fn register_web_font(bytes: &[u8]) -> Result<(), wasm_bindgen::JsError> {
    crate::theme::register_web_font_bytes(bytes.to_vec())
        .map_err(|err| wasm_bindgen::JsError::new(&format!("{err:#}")))
}

/// Generate a random 53-bit CRDT client id for a new live room session.
#[cfg(not(target_family = "wasm"))]
pub(crate) fn fresh_client_id() -> u64 {
    blocksuite_playground_doc::random_client_id()
}

/// Generate a random 53-bit CRDT client id for a new live room session on Wasm.
#[cfg(all(target_family = "wasm", feature = "standalone-web"))]
pub(crate) fn fresh_client_id() -> u64 {
    blocksuite_playground_doc::client_id_from_seed(
        (js_sys::Math::random() * 9_007_199_254_740_992.0) as u64,
    )
}

#[cfg(all(target_family = "wasm", feature = "standalone-web"))]
fn system_theme(appearance: ui::WindowAppearance) -> PlaygroundTheme {
    match appearance {
        ui::WindowAppearance::Light | ui::WindowAppearance::VibrantLight => PlaygroundTheme::Light,
        ui::WindowAppearance::Dark | ui::WindowAppearance::VibrantDark => PlaygroundTheme::Dark,
    }
}

/// Opens the fullscreen playground window on the page canvas.
///
/// The standalone playground page calls this after it registered its fonts with
/// [`register_web_font`]. It throws before it starts the application when the
/// fonts miss a required family. The Web thin host (`/host/`) loads the same
/// module only for its CRDT helpers and never calls it.
#[cfg(all(target_family = "wasm", feature = "standalone-web"))]
#[wasm_bindgen::prelude::wasm_bindgen]
pub fn wasm_main() -> Result<(), wasm_bindgen::JsError> {
    crate::theme::check_web_fonts()
        .map_err(|err| wasm_bindgen::JsError::new(&format!("{err:#}")))?;
    let platform = std::rc::Rc::new(ui::WebPlatform::new(false));
    ui::Application::with_platform(platform).run(|cx| {
        if let Err(err) = register_bundled_fonts(cx) {
            panic!("failed to register bundled fonts on web: {err:#}");
        }
        let (mut options, theme_override) = web_options();
        if let Err(err) = cx.open_window(ui::WindowOptions::default(), |window, cx| {
            options.theme = theme_override.unwrap_or_else(|| system_theme(window.appearance()));
            let view = cx.new(|cx| {
                let mut view = PlaygroundView::with_options(options, cx);
                if theme_override.is_none() {
                    view.theme_follows_system = true;
                    cx.observe_window_appearance(window, |view, window, cx| {
                        view.update_theme(system_theme(window.appearance()), true, cx);
                    })
                    .detach();
                }
                view
            });
            crate::wasm_preview::set_standalone_pdf_target(view.downgrade(), cx);
            view
        }) {
            panic!("failed to open playground web window: {err:#}");
        }
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn playground_appearance_follows_system_until_the_user_toggles() {
        let session = crate::tests::open(
            1280,
            800,
            PlaygroundOptions {
                theme: PlaygroundTheme::Dark,
                ..Default::default()
            },
        );
        session.view(|view, cx| {
            assert_eq!(view.theme, PlaygroundTheme::Dark);
            view.theme_follows_system = true;
            for theme in [PlaygroundTheme::Light, PlaygroundTheme::Dark] {
                view.update_theme(theme, true, cx);
                assert_eq!(view.theme, theme);
            }
            view.set_theme(view.theme.toggled(), cx);
            assert_eq!(view.theme, PlaygroundTheme::Light);
            view.update_theme(PlaygroundTheme::Dark, true, cx);
            assert_eq!(view.theme, PlaygroundTheme::Light);
        });
    }
}
