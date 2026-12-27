#ifndef AFFINE_MOBILE_HOST_H
#define AFFINE_MOBILE_HOST_H

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

typedef struct AffineIosHost AffineIosHost;
typedef struct AffineIosWorkspace AffineIosWorkspace;

typedef struct AffineIosByteBuffer {
  uint8_t *ptr;
  size_t len;
} AffineIosByteBuffer;

typedef struct AffineWindowInsets {
  float safe_top;
  float safe_right;
  float safe_bottom;
  float safe_left;
  /* Absolute docked keyboard overlap height from the window bottom edge in logical points
   * (0 for floating, split, hardware, or hidden keyboards). Do not subtract safe_bottom;
   * Rust ui::WindowInsets::effective() computes safe_area.bottom.max(ime.bottom). */
  float ime_bottom;
} AffineWindowInsets;

typedef struct AffineUtf16Range {
  uint32_t location;
  uint32_t length;
} AffineUtf16Range;

typedef struct AffinePoint {
  float x;
  float y;
} AffinePoint;

typedef struct AffineRect {
  float x;
  float y;
  float width;
  float height;
} AffineRect;

typedef struct AffineTeardropHandleLayout {
  bool visible;
  bool drop_above;
  float stem_x;
  float stem_top_y;
  float stem_bottom_y;
  float stem_width;
  float drop_center_x;
  float drop_center_y;
  float drop_radius;
  float drop_offset_x;
} AffineTeardropHandleLayout;

typedef struct AffineLoupeLayout {
  bool visible;
  float center_x;
  float center_y;
  float focus_x;
  float focus_y;
  float diameter;
  float zoom_scale;
} AffineLoupeLayout;

typedef struct AffineSelectionOverlayState {
  bool has_selection;
  bool is_collapsed;
  bool is_rtl;
  uint8_t active_drag_handle;
  bool show_floating_menu;
  AffineUtf16Range range;
  AffinePoint drag_probe_point;
  AffineTeardropHandleLayout start_handle;
  AffineTeardropHandleLayout end_handle;
  AffineLoupeLayout loupe;
  AffineRect menu_anchor_rect;
} AffineSelectionOverlayState;

typedef struct AffineKeyboardAvoidanceMetrics {
  float raw_overlap_pt;
  float ime_bottom_pt;
  float ime_above_safe_bottom_pt;
  float effective_bottom_pt;
  bool is_floating_or_split;
  bool is_hardware_or_hidden;
} AffineKeyboardAvoidanceMetrics;

typedef struct AffinePdfPageSize {
  float width_pt;
  float height_pt;
} AffinePdfPageSize;

typedef struct AffinePdfRenderPlan {
  uint32_t target_width_px;
  uint32_t target_height_px;
  size_t byte_len;
  uint32_t error;
} AffinePdfRenderPlan;

typedef void (*AffineHapticsCallback)(uint8_t pattern, void *user_data);

typedef uint64_t (*AffinePdfOpenDocFn)(
    const uint8_t *pdf_ptr,
    size_t pdf_len,
    void *user_data);

typedef void (*AffinePdfCloseDocFn)(
    uint64_t doc_id,
    void *user_data);

typedef uint32_t (*AffinePdfDocPageCountFn)(
    uint64_t doc_id,
    void *user_data);

typedef bool (*AffinePdfDocPageSizeFn)(
    uint64_t doc_id,
    uint32_t page_index,
    AffinePdfPageSize *out_size,
    void *user_data);

typedef bool (*AffinePdfDocRenderRgba8Fn)(
    uint64_t doc_id,
    uint32_t page_index,
    uint32_t target_width_px,
    uint32_t target_height_px,
    uint8_t *out_rgba_ptr,
    size_t out_rgba_len,
    void *user_data);

typedef struct AffinePdfProvider {
  AffinePdfOpenDocFn open_doc;
  AffinePdfCloseDocFn close_doc;
  AffinePdfDocPageCountFn doc_page_count;
  AffinePdfDocPageSizeFn doc_page_size;
  AffinePdfDocRenderRgba8Fn doc_render_rgba8;
  void *user_data;
} AffinePdfProvider;

typedef struct AffineSelectionRect {
  AffineRect rect;
  bool contains_start;
  bool contains_end;
} AffineSelectionRect;

typedef AffineRect (*AffineTextCaretRectFn)(
    const uint16_t *utf16_ptr,
    size_t utf16_len,
    uint32_t utf16_offset,
    float viewport_w,
    AffineWindowInsets insets,
    void *user_data);

typedef uint32_t (*AffineTextClosestOffsetFn)(
    const uint16_t *utf16_ptr,
    size_t utf16_len,
    AffinePoint point,
    uint32_t preferred_offset,
    float viewport_w,
    AffineWindowInsets insets,
    void *user_data);

typedef size_t (*AffineTextSelectionRectsFn)(
    const uint16_t *utf16_ptr,
    size_t utf16_len,
    AffineUtf16Range range,
    float viewport_w,
    AffineWindowInsets insets,
    AffineSelectionRect *out_rects,
    size_t capacity,
    void *user_data);

typedef bool (*AffineTextSelectionEndpointCaretsFn)(
    const uint16_t *utf16_ptr,
    size_t utf16_len,
    AffineUtf16Range range,
    float viewport_w,
    AffineWindowInsets insets,
    AffineRect *out_start,
    AffineRect *out_end,
    void *user_data);

typedef bool (*AffineTextRenderLoupeRgba8Fn)(
    const uint16_t *utf16_ptr,
    size_t utf16_len,
    AffineUtf16Range selected_range,
    float viewport_w,
    AffineWindowInsets insets,
    float focus_x,
    float focus_y,
    uint32_t diameter_px,
    float zoom_scale,
    uint8_t *out_rgba_ptr,
    size_t out_rgba_len,
    void *user_data);

typedef struct AffineTextProvider {
  AffineTextCaretRectFn caret_rect;
  AffineTextClosestOffsetFn closest_offset;
  AffineTextSelectionRectsFn selection_rects;
  AffineTextSelectionEndpointCaretsFn selection_endpoint_carets;
  AffineTextRenderLoupeRgba8Fn render_loupe_rgba8;
  void *user_data;
} AffineTextProvider;

void affine_ios_string_free(char *ptr);

void affine_ios_bytes_free(AffineIosByteBuffer buf);

AffineIosHost *affine_ios_host_create(
    void *metal_layer,
    float width_pt,
    float height_pt,
    float scale_factor);

/* Mobile product shell root (Home, Explorer, Journals, Search, Settings, Page). */
AffineIosHost *affine_ios_host_create_shell(
    void *metal_layer,
    float width_pt,
    float height_pt,
    float scale_factor,
    const char *language_tag,
    int64_t now_ms,
    int32_t utc_offset_minutes,
    bool dark);

/* 0 bare editor root, 1 Home, 2 Explorer, 3 Journals, 4 Search, 5 Page, 6 Settings. */
uint8_t affine_ios_host_shell_route(const AffineIosHost *host);

bool affine_ios_host_handle_back(AffineIosHost *host);

/* Free with affine_ios_string_free. */
char *affine_ios_host_shell_accessibility_json(const AffineIosHost *host);

/* Number of distinct accessibility trees published. Zero before publication. */
uint64_t affine_ios_host_shell_accessibility_publish_count(const AffineIosHost *host);

/* Page scroll offset and largest offset in points, finite, with 0 <= offset_y <= max_offset_y. */
typedef struct AffineIosPageScroll {
  float offset_y;
  float max_offset_y;
} AffineIosPageScroll;

/* Scroll in canvas points. Return 0 if rejected, 1 if dispatched, or 2 with the new Page position.
   out_page can be NULL. The call writes it only when it returns 2. */
int32_t affine_ios_host_shell_accessibility_scroll(AffineIosHost *host, float x, float y, float delta_y,
                                                   AffineIosPageScroll *out_page);

/* Focus or activate by node ID. Return 1 if handled, 0 if refused, or -1 if host-owned. */
int32_t affine_ios_host_shell_perform_accessibility_action(AffineIosHost *host,
                                                         const char *node_id, bool focus);

bool affine_ios_host_shell_mount_workspaces(
    AffineIosHost *host,
    const char *base_dir,
    const char *space_ids_json,
    int64_t now_ms);

/* Prepare the reserved first workspace on disk. Free the page ID with affine_ios_string_free. */
char *affine_ios_host_prepare_first_workspace(
    const char *base_dir,
    const char *space_id,
    int64_t now_ms);

int64_t affine_ios_host_shell_flush_workspace(AffineIosHost *host);

bool affine_ios_host_first_workspace_has_no_cloud_target(AffineIosHost *host);

/* Free with affine_ios_string_free. */
char *affine_ios_host_shell_mounted_local_workspace_id(const AffineIosHost *host);

bool affine_ios_host_shell_release_memory(AffineIosHost *host);

char *affine_ios_host_shell_ingest_share(
    AffineIosHost *host,
    const char *space_id,
    const char *request_json,
    const uint8_t *blob_ptr,
    size_t blob_len);

bool affine_ios_host_apply_cloud_event(const AffineIosHost *host, const char *json);
void affine_ios_host_set_network_unmetered(AffineIosHost *host, bool unmetered);
AffineIosByteBuffer affine_ios_host_take_export(const AffineIosHost *host);
bool affine_ios_host_export_is_current(const AffineIosHost *host, uint64_t generation);
// Export outcome: 0 failed, 1 completed, 2 dismissed or handed off.
void affine_ios_host_finish_export(const AffineIosHost *host, uint64_t generation, int32_t outcome);
uint32_t affine_ios_host_take_media_request(const AffineIosHost *host);
bool affine_ios_host_ingest_media(
    const AffineIosHost *host, uint32_t request, const char *filename,
    const char *mime, const uint8_t *bytes, size_t len);
bool affine_ios_host_can_swipe_back(const AffineIosHost *host);
uint8_t affine_ios_host_take_shell_haptic(const AffineIosHost *host);

bool affine_ios_host_shell_open_url(AffineIosHost *host, const char *url);

void affine_ios_host_destroy(AffineIosHost *host);

void affine_ios_host_resize(
    AffineIosHost *host,
    float width_pt,
    float height_pt,
    float scale_factor);

void affine_ios_host_set_insets(
    AffineIosHost *host,
    AffineWindowInsets insets);

uint32_t affine_ios_host_render_frame(
    AffineIosHost *host,
    double frame_timestamp_sec);

bool affine_ios_host_is_dirty(const AffineIosHost *host);

int64_t affine_ios_host_next_timer_delay_ms(AffineIosHost *host);

typedef void (*AffineFrameWakeCallback)(void *user_data);

void affine_ios_host_set_frame_wake_callback(
    AffineIosHost *host,
    AffineFrameWakeCallback callback,
    void *user_data);

void affine_ios_host_request_frame(AffineIosHost *host);

/* Called with true before audio playback opens the output device and with false after it
 * released the device. The playback worker thread calls it. Only a new callback set while
 * playback runs gets its first true on the thread that sets it. */
typedef void (*AffineAudioSessionCallback)(bool active, void *user_data);

/* Sets the audio session callback (NULL removes it). After the call returns, the earlier
 * callback is never called again. Never call this function from inside the callback: it waits
 * for the lock that the callback runs under. Replace the callback after it returned. */
void affine_ios_host_audio_set_session_callback(
    AffineAudioSessionCallback callback,
    void *user_data);

/* Pauses the playing audio attachment. Returns true when a block paused. */
bool affine_ios_host_audio_pause_active(void);

void affine_ios_host_insert_text(
    AffineIosHost *host,
    const uint16_t *utf16_ptr,
    size_t utf16_len);

void affine_ios_host_delete_backward(AffineIosHost *host);

void affine_ios_host_delete_range(
    AffineIosHost *host,
    AffineUtf16Range range);

void affine_ios_host_set_selected_range(
    AffineIosHost *host,
    AffineUtf16Range range);

void affine_ios_host_replace_range(
    AffineIosHost *host,
    AffineUtf16Range range,
    const uint16_t *utf16_ptr,
    size_t utf16_len);

void affine_ios_host_set_marked_text(
    AffineIosHost *host,
    const uint16_t *utf16_ptr,
    size_t utf16_len,
    AffineUtf16Range selected_range);

void affine_ios_host_unmark_text(AffineIosHost *host);

AffineUtf16Range affine_ios_host_selected_range(const AffineIosHost *host);

AffineUtf16Range affine_ios_host_marked_range(const AffineIosHost *host);

bool affine_ios_host_wants_code_input(const AffineIosHost *host);

typedef void (*AffineTextInputChangedCallback)(uint8_t change_kind, void *user_data);

bool affine_ios_host_is_dark_theme(const AffineIosHost *host);

void affine_ios_host_set_dark_theme(AffineIosHost *host, bool dark);

void *affine_ios_host_metal_layer(const AffineIosHost *host);

size_t affine_ios_host_utf16_len(const AffineIosHost *host);

size_t affine_ios_host_copy_utf16(
    const AffineIosHost *host,
    uint16_t *out_ptr,
    size_t capacity);

void affine_ios_host_touch_event(
    AffineIosHost *host,
    uint64_t touch_id,
    uint8_t phase,
    float x,
    float y,
    uint64_t timestamp_ms);

void affine_ios_host_touch_moved_batch(
    AffineIosHost *host,
    uint64_t touch_id,
    const float *xs,
    const float *ys,
    const uint64_t *timestamps_ms,
    size_t count);

void affine_ios_host_key_down(
    AffineIosHost *host,
    const char *key,
    const char *key_char,
    bool shift,
    bool cmd,
    bool ctrl,
    bool alt);

void affine_ios_host_set_form_factor(
    AffineIosHost *host,
    uint8_t form_factor);

bool affine_ios_host_edgeless_readonly(const AffineIosHost *host);

bool affine_ios_host_database_readonly(const AffineIosHost *host);

bool affine_ios_host_wants_software_keyboard(const AffineIosHost *host);

bool affine_ios_host_take_software_keyboard_request(AffineIosHost *host);

void affine_ios_host_set_mode(
    AffineIosHost *host,
    uint8_t mode);

void affine_ios_host_set_text_input_callback(
    AffineIosHost *host,
    AffineTextInputChangedCallback cb,
    void *user_data);

typedef void (*AffineOpenUrlCallback)(const char *url_utf8, void *user_data);

void affine_ios_host_set_open_url_callback(
    AffineIosHost *host,
    AffineOpenUrlCallback cb,
    void *user_data);

uint64_t affine_ios_host_text_input_change_seq(const AffineIosHost *host);

void affine_ios_host_reset_empty_doc(AffineIosHost *host);

void affine_ios_host_load_showcase_doc(AffineIosHost *host);

char *affine_ios_auth_resolve_installation_id(
    const char *existing,
    bool *out_created);

bool affine_ios_legacy_is_permitted_key(const char *key);
char *affine_ios_legacy_storage_parse_snapshot_json(const char *snapshot_json);

char *affine_ios_legacy_storage_plan_write_back_json(
    const char *state_json,
    const char *previous_keys_json);

bool affine_ios_legacy_storage_verify_write_back_json(
    const char *plan_json,
    const char *readback_snapshot_json);

char *affine_ios_workspace_resolve_path(
    const char *documents_dir,
    const char *space_type,
    const char *peer,
    const char *space_id);

AffineIosWorkspace *affine_ios_workspace_open(
    const char *documents_dir,
    const char *space_type,
    const char *peer,
    const char *space_id,
    const char *allowlist_json_or_null);

AffineIosWorkspace *affine_ios_workspace_open_existing_local(
    const char *documents_dir,
    const char *space_id,
    const char *allowlist_json);

void affine_ios_workspace_close(AffineIosWorkspace *ws);

AffineIosByteBuffer affine_ios_workspace_read_doc(
    const AffineIosWorkspace *ws,
    const char *doc_id);

char *affine_ios_workspace_read_page_snapshot_json(
    const AffineIosWorkspace *ws,
    const char *doc_id,
    uint64_t client_id);

AffineIosByteBuffer affine_ios_workspace_edit_paragraph_text(
    const AffineIosWorkspace *ws,
    const char *doc_id,
    const char *block_id,
    uint64_t utf16_index,
    uint64_t delete_len,
    const char *insert_text,
    uint64_t client_id,
    int64_t now_ms);

AffineIosByteBuffer affine_ios_workspace_export_doc_diff(
    const AffineIosWorkspace *ws,
    const char *doc_id,
    const uint8_t *remote_sv_ptr,
    size_t remote_sv_len);

AffineIosByteBuffer affine_ios_workspace_apply_remote_update(
    const AffineIosWorkspace *ws,
    const char *doc_id,
    const uint8_t *update_ptr,
    size_t update_len,
    const char *peer,
    int64_t remote_clock_ms,
    int64_t local_now_ms);

bool affine_ios_workspace_checkpoint_passive(const AffineIosWorkspace *ws);

bool affine_ios_workspace_checkpoint(const AffineIosWorkspace *ws);

AffineWindowInsets affine_ios_host_insets(const AffineIosHost *host);

float affine_ios_host_ime_above_safe_bottom(const AffineIosHost *host);

AffineKeyboardAvoidanceMetrics affine_ios_keyboard_compute_avoidance(
    AffineRect window_bounds,
    AffineRect keyboard_frame_in_window,
    float safe_bottom,
    bool is_hidden);

void affine_ios_host_begin_keyboard_transition(
    AffineIosHost *host,
    float target_ime_bottom_pt,
    double start_timestamp_sec,
    double duration_sec);

AffineWindowInsets affine_ios_host_sample_keyboard_frame(
    AffineIosHost *host,
    float safe_top,
    float safe_right,
    float safe_bottom,
    float safe_left,
    double frame_timestamp_sec);

AffineSelectionOverlayState affine_ios_host_selection_set(
    AffineIosHost *host,
    AffineRect start_caret,
    AffineRect end_caret,
    AffineUtf16Range range,
    uint8_t writing_direction);

void affine_ios_host_selection_clear(AffineIosHost *host);

AffineSelectionOverlayState affine_ios_host_selection_state(
    const AffineIosHost *host);

uint8_t affine_ios_host_selection_hit_test(
    const AffineIosHost *host,
    AffinePoint point,
    float hit_radius_pt);

bool affine_ios_host_selection_begin_drag(
    AffineIosHost *host,
    uint8_t handle_kind,
    AffinePoint touch_point);

AffinePoint affine_ios_host_selection_drag_probe(
    const AffineIosHost *host,
    AffinePoint touch_point);

uint32_t affine_ios_host_selection_drag_anchor(
    const AffineIosHost *host);

AffineSelectionOverlayState affine_ios_host_selection_apply_drag_endpoints(
    AffineIosHost *host,
    AffinePoint touch_point,
    uint32_t target_offset,
    AffineRect start_caret,
    AffineRect end_caret);

AffineSelectionOverlayState affine_ios_host_selection_end_drag(
    AffineIosHost *host);

void affine_ios_host_set_text_provider(
    AffineIosHost *host,
    AffineTextProvider provider);

uint8_t affine_ios_host_text_writing_direction(
    const AffineIosHost *host);

AffineRect affine_ios_host_text_caret_rect(
    const AffineIosHost *host,
    uint32_t utf16_offset);

size_t affine_ios_host_text_selection_rects(
    const AffineIosHost *host,
    AffineUtf16Range range,
    AffineSelectionRect *out_rects,
    size_t capacity);

bool affine_ios_host_text_selection_endpoint_carets(
    const AffineIosHost *host,
    AffineUtf16Range range,
    AffineRect *out_start,
    AffineRect *out_end);

uint32_t affine_ios_host_text_closest_offset(
    const AffineIosHost *host,
    AffinePoint point);

uint32_t affine_ios_host_text_closest_offset_preferred(
    const AffineIosHost *host,
    AffinePoint point,
    uint32_t preferred_offset);

AffineIosByteBuffer affine_ios_host_render_loupe_rgba8(
    const AffineIosHost *host,
    float focus_x,
    float focus_y,
    uint32_t diameter_px,
    float zoom_scale);

uint32_t affine_ios_pdf_validate_bytes(
    const uint8_t *pdf_ptr,
    size_t pdf_len);

AffinePdfRenderPlan affine_ios_pdf_plan_render(
    uint32_t page_index,
    uint32_t page_count,
    uint32_t target_width_px,
    uint32_t target_height_px);

void affine_ios_host_set_pdf_provider(
    AffineIosHost *host,
    AffinePdfProvider provider);

uint64_t affine_ios_host_pdf_open(
    const AffineIosHost *host,
    const uint8_t *pdf_ptr,
    size_t pdf_len,
    uint32_t *out_error);

void affine_ios_host_pdf_close(
    const AffineIosHost *host,
    uint64_t doc_id);

uint32_t affine_ios_host_pdf_doc_page_count(
    const AffineIosHost *host,
    uint64_t doc_id,
    uint32_t *out_error);

bool affine_ios_host_pdf_doc_page_size(
    const AffineIosHost *host,
    uint64_t doc_id,
    uint32_t page_index,
    AffinePdfPageSize *out_size,
    uint32_t *out_error);

AffineIosByteBuffer affine_ios_host_pdf_doc_render_page_rgba8(
    const AffineIosHost *host,
    uint64_t doc_id,
    uint32_t page_index,
    uint32_t target_width_px,
    uint32_t target_height_px,
    uint32_t *out_error);

/* Stateless convenience wrappers; production callers should prefer affine_ios_host_pdf_open/close handles. */
uint32_t affine_ios_host_pdf_page_count(
    const AffineIosHost *host,
    const uint8_t *pdf_ptr,
    size_t pdf_len,
    uint32_t *out_error);

AffineIosByteBuffer affine_ios_host_pdf_render_page_rgba8(
    const AffineIosHost *host,
    const uint8_t *pdf_ptr,
    size_t pdf_len,
    uint32_t page_index,
    uint32_t target_width_px,
    uint32_t target_height_px,
    uint32_t *out_error);

void affine_ios_host_set_haptics_callback(
    AffineIosHost *host,
    AffineHapticsCallback callback,
    void *user_data);

bool affine_ios_host_trigger_haptic(
    AffineIosHost *host,
    uint8_t pattern);

uint64_t affine_ios_host_haptic_count(
    const AffineIosHost *host,
    uint8_t pattern);

uint64_t affine_ios_host_haptic_total_count(
    const AffineIosHost *host);

/* Document-level selection, multi-MIME clipboard, and full-document UITextPosition C ABI. */

typedef void (*AffineClipboardWriteFn)(
    const uint8_t *utf8_ptr,
    size_t utf8_len,
    void *user_data);

typedef void (*AffineClipboardReadSinkFn)(
    const uint8_t *utf8_ptr,
    size_t utf8_len,
    void *ctx);

typedef void (*AffineClipboardReadFn)(
    AffineClipboardReadSinkFn sink,
    void *ctx,
    void *user_data);

typedef struct AffineClipboardProvider {
  AffineClipboardWriteFn write_json;
  AffineClipboardReadFn read_json;
  void *user_data;
} AffineClipboardProvider;

typedef struct AffineDocumentSelectionSnapshot {
  bool has_selection;
  bool is_collapsed;
  bool is_reversed;
  bool start_is_rtl;
  bool end_is_rtl;
  bool start_visible;
  bool end_visible;
  bool menu_anchor_visible;
  bool menu_suppressed_for_motion;
  AffineRect start_caret;
  AffineRect end_caret;
  AffineRect menu_anchor_rect;
  uint32_t action_mask;
  uint64_t menu_request_seq;
  size_t rect_count;
} AffineDocumentSelectionSnapshot;

typedef struct AffineDocumentSelectionRect {
  AffineRect rect;
  bool is_rtl;
  bool contains_start;
  bool contains_end;
} AffineDocumentSelectionRect;

typedef struct AffineDocPosition {
  bool valid;
  int32_t block_order;
  uint32_t utf16_offset;
  uint64_t endpoint_token;
} AffineDocPosition;

void affine_ios_host_set_clipboard_provider(
    AffineIosHost *host,
    AffineClipboardProvider provider);

void affine_ios_host_set_page_readonly(
    AffineIosHost *host,
    bool readonly);

bool affine_ios_host_is_surface_readonly(
    const AffineIosHost *host);

void affine_ios_host_restore_software_keyboard(
    AffineIosHost *host);

bool affine_ios_host_restore_software_keyboard_after_text_tap(
    AffineIosHost *host);

AffineDocumentSelectionSnapshot affine_ios_host_document_selection_snapshot(
    const AffineIosHost *host);

void affine_ios_host_doc_selection_endpoint_tokens(
    const AffineIosHost *host,
    uint64_t *out_start,
    uint64_t *out_end);

size_t affine_ios_host_document_selection_rects(
    const AffineIosHost *host,
    AffineDocumentSelectionRect *out_rects,
    size_t capacity);

size_t affine_ios_host_doc_selection_preview_rects(
    const AffineIosHost *host,
    uint64_t fixed_endpoint_token,
    float fx,
    float fy,
    AffineDocumentSelectionRect *out_rects,
    size_t capacity);

bool affine_ios_host_doc_caret_rect_at_point(
    const AffineIosHost *host,
    float x,
    float y,
    AffineRect *out_rect);

char *affine_ios_host_selected_plain_text(
    const AffineIosHost *host);

bool affine_ios_host_should_forward_touch_immediately(
    const AffineIosHost *host,
    float x,
    float y);

bool affine_ios_host_select_word_at_point(
    AffineIosHost *host,
    float x,
    float y);

void affine_ios_host_bump_selection_menu_request_seq(
    AffineIosHost *host);

bool affine_ios_host_doc_selection_begin_drag(
    AffineIosHost *host,
    uint8_t handle);

bool affine_ios_host_doc_selection_update_drag(
    AffineIosHost *host,
    float x,
    float y);

void affine_ios_host_doc_selection_end_drag(
    AffineIosHost *host);

bool affine_ios_host_doc_selection_select_from_endpoint_token(
    AffineIosHost *host,
    uint64_t fixed_endpoint_token,
    float fx,
    float fy);

bool affine_ios_host_doc_selection_select_between_points(
    AffineIosHost *host,
    float ax,
    float ay,
    float fx,
    float fy);

bool affine_ios_host_doc_selection_select_between_endpoint_tokens(
    AffineIosHost *host,
    uint64_t start_endpoint_token,
    uint64_t end_endpoint_token);

void affine_ios_host_selection_action_copy(AffineIosHost *host);
void affine_ios_host_selection_action_cut(AffineIosHost *host);
void affine_ios_host_selection_action_paste(AffineIosHost *host);
void affine_ios_host_selection_action_select_all(AffineIosHost *host);

int32_t affine_ios_host_focused_block_order(const AffineIosHost *host);

bool affine_ios_host_doc_document_bounds(
    const AffineIosHost *host,
    AffineDocPosition *out_start,
    AffineDocPosition *out_end);

bool affine_ios_host_doc_selection_positions(
    const AffineIosHost *host,
    AffineDocPosition *out_start,
    AffineDocPosition *out_end);

AffineDocPosition affine_ios_host_doc_hit_position(
    const AffineIosHost *host,
    float x,
    float y);

bool affine_ios_host_doc_caret_rect_for_token(
    const AffineIosHost *host,
    uint64_t endpoint_token,
    AffineRect *out_rect);

size_t affine_ios_host_doc_selection_rects_between_tokens(
    const AffineIosHost *host,
    uint64_t start_endpoint_token,
    uint64_t end_endpoint_token,
    AffineDocumentSelectionRect *out_rects,
    size_t capacity);

AffineDocPosition affine_ios_host_doc_step_position(
    const AffineIosHost *host,
    uint64_t endpoint_token,
    ptrdiff_t delta);

bool affine_ios_host_doc_word_range(
    const AffineIosHost *host,
    uint64_t endpoint_token,
    AffineDocPosition *out_start,
    AffineDocPosition *out_end);

int32_t affine_ios_host_doc_offset_between_tokens(
    const AffineIosHost *host,
    uint64_t from_token,
    uint64_t to_token);

char *affine_ios_host_doc_text_between_tokens(
    const AffineIosHost *host,
    uint64_t start_endpoint_token,
    uint64_t end_endpoint_token);

/* Zero-CocoaPods iOS Native Islands (Atomic SQLite ShareExtension, AffinePaywall). */

char *affine_ios_workspace_ingest_share_item(
    const AffineIosWorkspace *ws,
    const char *request_json,
    const uint8_t *blob_bytes_ptr,
    size_t blob_bytes_len);

AffineIosByteBuffer affine_ios_workspace_read_blob(
    const AffineIosWorkspace *ws,
    const char *blob_key);

bool affine_ios_island_paywall_set_products_json(
    AffineIosHost *host,
    const char *products_json);

bool affine_ios_island_paywall_begin_purchase(
    AffineIosHost *host,
    const char *product_id);

bool affine_ios_island_paywall_complete_jws(
    AffineIosHost *host,
    const char *product_id,
    const char *transaction_id,
    const char *jws_representation);

bool affine_ios_island_paywall_finish_non_verified(
    AffineIosHost *host,
    uint8_t outcome_kind,
    const char *reason);

bool affine_ios_island_paywall_clear_entitlements(AffineIosHost *host);

char *affine_ios_island_paywall_state_json(const AffineIosHost *host);

/*
 * Cloud accounts (`src/cloud/`). One host thread loops on `affine_ios_cloud_next_call`,
 * runs each call, and answers Keychain and HTTP calls with `affine_ios_cloud_complete`
 * (Keychain `OSStatus`, or the HTTP status; a negative HTTP status is a transport failure).
 * After `affine_ios_cloud_close`, `affine_ios_cloud_next_call` returns NULL; the host thread
 * then calls `affine_ios_cloud_destroy` as the last use of the handle.
 */
typedef struct AffineCloudRuntime AffineCloudRuntime;

enum {
  AFFINE_CLOUD_CALL_KEYCHAIN = 1,
  AFFINE_CLOUD_CALL_HTTP = 2,
  AFFINE_CLOUD_CALL_WS_OPEN = 3,
  AFFINE_CLOUD_CALL_WS_TEXT = 4,
  AFFINE_CLOUD_CALL_WS_BINARY = 5,
  AFFINE_CLOUD_CALL_WS_CLOSE = 6,
  AFFINE_CLOUD_CALL_EVENT = 7,
  AFFINE_CLOUD_CALL_HTTP_STREAM_OPEN = 8,
  AFFINE_CLOUD_CALL_HTTP_STREAM_CANCEL = 9,
  AFFINE_CLOUD_CALL_HTTP_STREAM_RESUME = 10,
};

enum {
  AFFINE_CLOUD_KEYCHAIN_READ = 1,
  AFFINE_CLOUD_KEYCHAIN_WRITE = 2,
  AFFINE_CLOUD_KEYCHAIN_DELETE = 3,
  AFFINE_CLOUD_KEYCHAIN_LIST = 4,
};

typedef struct AffineCloudCall {
  uint64_t id;
  uint32_t kind;
  uint32_t op;
  uint64_t connection;
  char *service;
  char *account;
  char *method;
  char *url;
  /* One `name: value` pair on each line. */
  char *headers;
  uint8_t *body;
  size_t body_len;
  bool has_body;
} AffineCloudCall;

AffineCloudRuntime *affine_ios_cloud_create(const char *installation_id, const char *device_name);

void affine_ios_cloud_close(const AffineCloudRuntime *runtime);

void affine_ios_cloud_destroy(AffineCloudRuntime *runtime);

AffineCloudCall *affine_ios_cloud_next_call(const AffineCloudRuntime *runtime);

void affine_ios_cloud_call_free(AffineCloudCall *call);

bool affine_ios_cloud_complete(
    const AffineCloudRuntime *runtime,
    uint64_t id,
    int64_t status,
    const char *headers,
    const uint8_t *body,
    size_t body_len);

bool affine_ios_cloud_stream_head(
    const AffineCloudRuntime *runtime,
    uint64_t stream,
    int64_t status,
    const char *headers);

/* Returns 0 to continue, 1 to pause reading, or -1 when the stream was cancelled. */
int32_t affine_ios_cloud_stream_chunk(
    const AffineCloudRuntime *runtime,
    uint64_t stream,
    const uint8_t *data,
    size_t len);

bool affine_ios_cloud_stream_end(
    const AffineCloudRuntime *runtime,
    uint64_t stream,
    bool ok);

bool affine_ios_cloud_restore(const AffineCloudRuntime *runtime, int64_t now_ms);

bool affine_ios_cloud_start_oauth(
    const AffineCloudRuntime *runtime,
    const char *origin,
    const char *provider,
    int64_t now_ms);

/* `action`: 1 email, 2 password, 3 code, 4 send a code, 5 send a magic link, 6 cancel. */
bool affine_ios_cloud_sign_in(
    const AffineCloudRuntime *runtime,
    const char *origin,
    uint32_t action,
    const char *text,
    int64_t now_ms);

/* Returns false for a URL that is not `affine://authentication`. Never log the URL. */
bool affine_ios_cloud_open_url(const AffineCloudRuntime *runtime, const char *url, int64_t now_ms);

bool affine_ios_cloud_apple_credential(
    const AffineCloudRuntime *runtime,
    const char *code,
    const char *state,
    int64_t now_ms);

bool affine_ios_cloud_refresh(
    const AffineCloudRuntime *runtime,
    const char *origin,
    const char *user_id,
    int64_t now_ms);

/* `choice`: 0 none, 1 wait until synced, 2 save a local copy, 3 discard unsynced changes. */
bool affine_ios_cloud_sign_out(
    const AffineCloudRuntime *runtime,
    const char *origin,
    const char *user_id,
    uint64_t pending_unsynced,
    uint32_t choice,
    int64_t now_ms);

bool affine_ios_cloud_complete_local_copy_sign_out(
    const AffineCloudRuntime *runtime,
    const char *origin,
    const char *user_id,
    int64_t now_ms);

bool affine_ios_cloud_connect_workspace(
    const AffineCloudRuntime *runtime,
    const char *origin,
    const char *user_id,
    const char *workspace_id,
    int64_t now_ms);

bool affine_ios_cloud_disconnect_workspace(
    const AffineCloudRuntime *runtime,
    const char *origin,
    const char *user_id,
    const char *workspace_id,
    int64_t now_ms);

/* The current sign-in attempt. An `authorize` or `appleAuthorize` event opens its sheet only
 * while its `attempt` is still this one. */
uint64_t affine_ios_cloud_auth_attempt(const AffineCloudRuntime *runtime);

/* Call about once a second while the last `syncPeers` event reported a nonzero count. */
bool affine_ios_cloud_tick(const AffineCloudRuntime *runtime, int64_t now_ms);

/* `kind`: 1 opened, 2 text frame, 3 binary frame, 4 closed (`data` holds the reason). */
bool affine_ios_cloud_socket_event(
    const AffineCloudRuntime *runtime,
    uint64_t connection,
    uint32_t kind,
    const uint8_t *data,
    size_t len,
    int64_t now_ms);
#ifdef __cplusplus
}
#endif

#endif
