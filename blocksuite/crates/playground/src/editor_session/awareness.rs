use std::{collections::BTreeMap, rc::Rc, sync::Arc, time::Duration};

use blocksuite_playground_doc::awareness::AwarenessPayload;
use serde_json::{Value, json};
use ui::{Context, Pixels, Point, Subscription, Task, Window};

use crate::{PlaygroundMode, PlaygroundView, view_room::presence_color_token};

type RemotePresence = Arc<[(u64, AwarenessPayload)]>;
const PUBLISH_INTERVAL_MS: f64 = 60.0;

pub(crate) struct EmbeddedAwareness {
    page_id: String,
    identity: Rc<()>,
    profile: AwarenessPayload,
    publish: Box<dyn Fn(AwarenessPayload)>,
    remotes: RemotePresence,
    sent: Option<AwarenessPayload>,
    sent_at: f64,
    cursor: Option<(f32, f32)>,
    pending_pointer: Option<Point<Pixels>>,
    publish_timer: Option<Task<()>>,
    _observer: Subscription,
    _receive: Task<()>,
}

impl PlaygroundView {
    /// Bind the shown page to the presence channel from its host.
    pub fn set_embedded_awareness(
        &mut self,
        page_id: &str,
        name: &str,
        client_id: u64,
        publish: impl Fn(AwarenessPayload) + 'static,
        mut receive: impl AsyncFnMut() -> RemotePresence + 'static,
        cx: &mut Context<Self>,
    ) {
        let identity = Rc::new(());
        let connection = Rc::downgrade(&identity);
        let observer = cx.observe(&cx.entity(), |view, _, cx| {
            view.announce_embedded_awareness(cx)
        });
        let receive = cx.spawn(async move |view, cx| {
            loop {
                let remotes = receive().await;
                let mut current = false;
                let _ = view.update(cx, |view, cx| {
                    if let Some(embedded) = view.embedded_awareness.as_mut()
                        && connection.ptr_eq(&Rc::downgrade(&embedded.identity))
                    {
                        current = true;
                        if embedded.remotes != remotes {
                            embedded.remotes = remotes;
                            cx.notify();
                        }
                    }
                });
                if !current {
                    break;
                }
            }
        });
        self.embedded_awareness = Some(EmbeddedAwareness {
            page_id: page_id.to_owned(),
            identity,
            profile: AwarenessPayload::new(
                name,
                format!("var({})", presence_color_token(client_id)),
            ),
            publish: Box::new(publish),
            remotes: Arc::default(),
            sent: None,
            sent_at: 0.0,
            cursor: None,
            pending_pointer: None,
            publish_timer: None,
            _observer: observer,
            _receive: receive,
        });
        self.announce_embedded_awareness(cx);
        cx.notify();
    }

    pub fn clear_embedded_awareness(&mut self, cx: &mut Context<Self>) {
        if self.embedded_awareness.take().is_some() {
            cx.notify();
        }
    }

    pub fn set_embedded_awareness_name(&mut self, name: &str, cx: &mut Context<Self>) {
        if let Some(embedded) = &mut self.embedded_awareness
            && embedded.profile.user.name != name
        {
            name.clone_into(&mut embedded.profile.user.name);
            self.announce_embedded_awareness(cx);
        }
    }

    /// Share selections only from the active editor.
    pub fn set_embedded_awareness_active(&mut self, active: bool, cx: &mut Context<Self>) {
        if self.embedded_awareness_active == active {
            return;
        }
        self.embedded_awareness_active = active;
        if !active && let Some(embedded) = &mut self.embedded_awareness {
            embedded.cursor = None;
            embedded.pending_pointer = None;
            embedded.publish_timer = None;
        }
        self.announce_embedded_awareness(cx);
    }

    pub(crate) fn embedded_remote_awareness(&self) -> &[(u64, AwarenessPayload)] {
        self.embedded_presence().unwrap_or_default()
    }

    /// Read the current document's presence from the same snapshot as the editor.
    pub fn embedded_presence(&self) -> Option<&[(u64, AwarenessPayload)]> {
        self.embedded_awareness
            .as_ref()
            .filter(|embedded| self.page_id.as_ref() == Some(&embedded.page_id))
            .map(|embedded| embedded.remotes.as_ref())
    }

    pub(crate) fn sample_edgeless_awareness_cursor(
        &mut self,
        pointer: Point<Pixels>,
        window: &mut Window,
        cx: &Context<Self>,
    ) {
        let Some(embedded) = self
            .embedded_awareness
            .as_mut()
            .filter(|_| self.embedded_awareness_active)
        else {
            return;
        };
        if embedded.pending_pointer.replace(pointer).is_some() {
            return;
        }
        let connection = Rc::downgrade(&embedded.identity);
        cx.on_next_frame(window, move |view, window, cx| {
            let (origin, _) = view.canvas_rect(window);
            let Some(embedded) = view
                .embedded_awareness
                .as_mut()
                .filter(|embedded| connection.ptr_eq(&Rc::downgrade(&embedded.identity)))
            else {
                return;
            };
            if let Some(pointer) = embedded.pending_pointer.take()
                && view.mode == PlaygroundMode::Edgeless
            {
                let world = view.edgeless.camera.screen_to_world(pointer, origin);
                embedded.cursor = Some((f32::from(world.x), f32::from(world.y)));
                view.announce_embedded_awareness(cx);
            }
        });
    }

    fn announce_embedded_awareness(&mut self, cx: &mut Context<Self>) {
        let Some(embedded) = self
            .embedded_awareness
            .as_ref()
            .filter(|embedded| self.page_id.as_ref() == Some(&embedded.page_id))
        else {
            return;
        };
        let page = self.mode == PlaygroundMode::Page;
        if !page && embedded.pending_pointer.is_some() {
            return;
        }
        let mut payload = embedded.profile.clone();
        let selections = if !self.embedded_awareness_active {
            Vec::new()
        } else if page {
            self.page_awareness_selections()
        } else {
            self.edgeless_awareness_selections(embedded.cursor)
        };
        payload.set_selection(format!("{}:native", embedded.page_id), selections);
        let now = self.now_ms(cx);
        let Some(embedded) = self.embedded_awareness.as_mut() else {
            return;
        };
        if page {
            embedded.cursor = None;
        }
        if embedded.sent.as_ref() == Some(&payload) {
            return;
        }
        let until_due = embedded.sent_at + PUBLISH_INTERVAL_MS - now;
        if self.embedded_awareness_active && embedded.sent.is_some() && until_due > 0.0 {
            if embedded.publish_timer.is_none() {
                let timer = cx
                    .background_executor()
                    .timer(Duration::from_millis(until_due.ceil() as u64));
                embedded.publish_timer = Some(cx.spawn(async move |view, cx| {
                    timer.await;
                    let _ = view.update(cx, |view, cx| {
                        if let Some(embedded) = view.embedded_awareness.as_mut() {
                            embedded.publish_timer = None;
                        }
                        view.announce_embedded_awareness(cx);
                    });
                }));
            }
            return;
        }
        embedded.sent_at = now;
        (embedded.publish)(payload.clone());
        embedded.sent = Some(payload);
    }

    fn page_awareness_selections(&self) -> Vec<Value> {
        if let Some(selection) = self.awareness_text_selection()
            && let Ok(selection) = serde_json::to_value(selection)
        {
            return vec![selection];
        }
        self.editor
            .block_selection
            .iter()
            .map(|id| json!({ "type": "block", "blockId": id }))
            .collect()
    }

    fn edgeless_awareness_selections(&self, cursor: Option<(f32, f32)>) -> Vec<Value> {
        let mut selections = Vec::new();
        if let Some((x, y)) = cursor {
            selections.push(json!({ "type": "cursor", "x": x, "y": y }));
        }
        let mut selected: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
        for id in self.edgeless_selection() {
            let owner = self
                .edgeless
                .authoring
                .painted_items
                .iter()
                .find(|item| &item.id == id)
                .and_then(|item| item.surface_id.as_deref())
                .unwrap_or(id);
            selected.entry(owner).or_default().push(id);
        }
        let editing = self.edgeless.authoring.inline_edit.is_some();
        selections.extend(selected.into_iter().map(|(block, elements)| {
            json!({ "type": "surface", "blockId": block, "elements": elements, "editing": editing })
        }));
        selections
    }
}

#[cfg(test)]
mod tests {
    use std::{cell::RefCell, future::pending};

    use blocksuite_playground_doc::awareness::{AWARENESS_EXPIRE_TIMEOUT_MS, RoomAwareness};
    use ui::{point, px};

    use super::*;
    use crate::{
        PlaygroundOptions,
        overlays::{ActiveSelection, OverlayEvent},
        tests::open,
    };

    #[test]
    fn embedded_awareness_throttles_to_60ms_and_keeps_the_latest_edgeless_pointer() {
        let session = open(
            960,
            720,
            PlaygroundOptions {
                hide_chrome: true,
                ..Default::default()
            },
        );
        session.frame();
        let sent = Rc::new(RefCell::new(Vec::new()));
        let updates = sent.clone();
        let page_id = session.view(|view, cx| {
            let page_id = view.active_page_id().unwrap().to_owned();
            view.set_embedded_awareness(
                &page_id,
                "Native",
                90,
                move |payload| updates.borrow_mut().push(payload),
                pending,
                cx,
            );
            page_id
        });
        assert_eq!(
            sent.borrow()[0].color,
            format!("var({})", presence_color_token(90))
        );
        for offset in 1..=3 {
            session.app.update(|cx| {
                session
                    .window
                    .update(cx, |view, window, cx| {
                        view.dispatch_overlay(
                            OverlayEvent::SetSelection(Some(ActiveSelection::caret(
                                "showcase-intro",
                                offset,
                            ))),
                            window,
                            cx,
                        );
                    })
                    .unwrap();
            });
            session.advance_clock(Duration::from_millis(10));
        }
        assert_eq!(sent.borrow().len(), 1);
        session.advance_clock(Duration::from_millis(29));
        assert_eq!(sent.borrow().len(), 1);
        session.advance_clock(Duration::from_millis(1));
        let selection = sent.borrow()[1]
            .page_selections(&page_id)
            .next()
            .unwrap()
            .clone();
        assert_eq!(selection["from"]["index"], 3);
        assert_eq!(sent.borrow().len(), 2);

        session.view(|view, cx| {
            view.set_mode_immediate(PlaygroundMode::Edgeless, cx);
            view.set_edgeless_camera(0.0, 0.0, 1.0, cx);
            view.edgeless_set_selection(["collect".to_owned()], cx);
        });
        session.frame();
        let before = sent.borrow().len();
        let sample_frame = |last_x| {
            let world = session.app.update(|cx| {
                session
                    .window
                    .update(cx, |view, window, cx| {
                        for x in last_x - 4..=last_x {
                            view.sample_edgeless_awareness_cursor(
                                point(px(x as f32), px(144.0)),
                                window,
                                cx,
                            );
                        }
                        let (origin, _) = view.canvas_rect(window);
                        view.edgeless
                            .camera
                            .screen_to_world(point(px(last_x as f32), px(144.0)), origin)
                    })
                    .unwrap()
            });
            assert_eq!(sent.borrow().len(), before);
            session.headless.request_frame();
            world
        };
        sample_frame(104);
        session.advance_clock(Duration::from_millis(16));
        let expected = sample_frame(114);
        session.view(|view, cx| view.set_embedded_awareness_name("Ling", cx));
        session.advance_clock(Duration::from_millis(43));
        assert_eq!(sent.borrow().len(), before);
        session.advance_clock(Duration::from_millis(1));
        assert_eq!(sent.borrow().len(), before + 1);
        let updates = sent.borrow();
        let latest = updates.last().unwrap();
        assert_eq!(latest.user.name, "Ling");
        let data: Vec<_> = latest.page_selections(&page_id).collect();
        assert_eq!(
            data[0],
            &json!({"type": "cursor", "x": f32::from(expected.x), "y": f32::from(expected.y)})
        );
        assert_eq!(data[1]["elements"], json!(["collect"]));
    }

    #[test]
    fn embedded_remote_presence_paints_with_or_without_profile_and_expires() {
        for mode in [PlaygroundMode::Page, PlaygroundMode::Edgeless] {
            let session = open(
                1280,
                800,
                PlaygroundOptions {
                    mode,
                    hide_chrome: true,
                    ..Default::default()
                },
            );
            session.frame();
            let (send, receive) = async_channel::unbounded::<RemotePresence>();
            let page_id = session.view(|view, cx| {
                view.edit_document(cx, |doc| doc.awareness.reset_subscription());
                let page_id = view.active_page_id().unwrap().to_owned();
                view.set_embedded_awareness(
                    &page_id,
                    "",
                    90,
                    |_| {},
                    async move || receive.recv().await.unwrap(),
                    cx,
                );
                if mode == PlaygroundMode::Edgeless {
                    view.set_edgeless_camera(0.0, 0.0, 0.75, cx);
                }
                page_id
            });
            let raw = match mode {
                PlaygroundMode::Page => json!([{"type":"block", "blockId":"showcase-intro"}]),
                PlaygroundMode::Edgeless => json!([
                    {"type":"cursor", "x":810, "y":500},
                    {"type":"surface", "blockId":"surface", "elements":["collect"], "editing":false},
                ]),
            };
            let mut payload = AwarenessPayload::new("Lin", "#18A0FB");
            payload.set_selection(&page_id, raw.as_array().unwrap().clone());
            let mut peer = RoomAwareness::new(71).unwrap();
            let update = peer.set_local_payload(&payload, 0).unwrap();
            let mut observer = RoomAwareness::new(72).unwrap();
            observer.apply_update(&update, 0).unwrap();
            let project = |room: &RoomAwareness| {
                send.try_send(
                    room.get_payload(71)
                        .into_iter()
                        .map(|payload| (71, payload))
                        .collect(),
                )
                .unwrap();
                session.advance_clock(Duration::ZERO);
                session.frame().0
            };
            let keys = match mode {
                PlaygroundMode::Page => ["page.presence.71.caret", "page.presence.71.selection.0"],
                PlaygroundMode::Edgeless => [
                    "edgeless.remote_cursor.71",
                    "edgeless.remote_selection.71.collect",
                ],
            };
            let visible = project(&observer);
            for key in keys {
                assert!(visible.elements.contains_key(key), "{key}");
            }
            if mode == PlaygroundMode::Edgeless {
                let mut extended = payload.clone();
                let mut selections = raw.as_array().unwrap().clone();
                selections.push(json!({"type":"surface", "blockId":"another-surface", "elements":["review", "collect"]}));
                extended.set_selection(&page_id, selections);
                send.try_send(Arc::from([(71, extended)])).unwrap();
                session.advance_clock(Duration::ZERO);
                session.view(|view, _| {
                    let peers =
                        view.edgeless_remote_peers(&crate::PlaygroundTheme::Light.palette());
                    assert_eq!(peers[0].selected_ids, ["collect", "review"]);
                });
            }
            observer.tick(AWARENESS_EXPIRE_TIMEOUT_MS).unwrap();
            let expired = project(&observer);
            for key in keys {
                assert!(!expired.elements.contains_key(key), "{key}");
            }

            let incomplete = serde_json::from_value(json!({
                "user": { "id": "js" },
                "selectionV2": { (page_id): raw },
            }))
            .unwrap();
            send.try_send(Arc::from([(71, incomplete)])).unwrap();
            session.advance_clock(Duration::ZERO);
            let frame = session.frame().0;
            assert!(frame.elements.contains_key(keys[0]));
            match mode {
                PlaygroundMode::Page => {
                    assert!(!frame.elements.contains_key("page.presence.71.label"));
                }
                PlaygroundMode::Edgeless => {
                    let label = &frame.elements["edgeless.remote_cursor.71.label"];
                    assert_eq!(label.text.as_deref(), Some("Unknown"));
                    assert!(label.bounds.width > 30.0);
                }
            }
        }
    }
}
