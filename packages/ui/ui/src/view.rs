use crate::{
    AnyElement, AnyEntity, AnyWeakEntity, App, Bounds, Context, Element, ElementId, Empty, Entity,
    EntityId, GlobalElementId, InspectorElementId, IntoElement, LayoutId, Pixels, Render,
    RenderOnce, StyleRefinement, WeakEntity, Window,
};
use anyhow::Result;
use std::{
    alloc::Layout,
    any::{TypeId, type_name},
    cell::Cell,
    fmt,
    marker::PhantomData,
    rc::Rc,
};

/// A dynamically-typed view handle that can be downcast to a specific `Entity<V>`.
///
/// This is the type-erased counterpart to [`ViewElement`]: it holds an entity plus
/// a function pointer to its render, and is itself a [`View`], so embedding it as an
/// element goes through the same [`ViewElement`] machinery as any other view.
#[derive(Clone, Debug)]
pub struct AnyView {
    entity: AnyEntity,
    render: fn(AnyEntity, &mut Window, &mut App) -> AnyElement,
    pub(crate) view_type_name: &'static str,
}

impl<V: Render> From<Entity<V>> for AnyView {
    fn from(value: Entity<V>) -> Self {
        AnyView {
            entity: value.into_any(),
            render: any_view::render::<V>,
            view_type_name: type_name::<V>(),
        }
    }
}

impl AnyView {
    /// Embed this view as a cached [`ViewElement`] laid out at `style`.
    ///
    /// The rendered subtree is recycled from the previous frame unless
    /// [Context::notify] was called on the backing entity since it was rendered
    /// (or [Window::refresh] is called, which ignores caching).
    pub fn cached(self, style: StyleRefinement) -> ViewElement<AnyView> {
        ViewElement(crate::fast::splice::cached(self, style), PhantomData)
    }

    /// Convert this to a weak handle.
    pub fn downgrade(&self) -> AnyWeakView {
        AnyWeakView {
            entity: self.entity.downgrade(),
            render: self.render,
            view_type_name: self.view_type_name,
        }
    }

    /// Convert this to a [Entity] of a specific type.
    /// If this handle does not contain a view of the specified type, returns itself in an `Err` variant.
    pub fn downcast<T: 'static>(self) -> Result<Entity<T>, Self> {
        match self.entity.downcast() {
            Ok(entity) => Ok(entity),
            Err(entity) => Err(Self {
                entity,
                render: self.render,
                view_type_name: self.view_type_name,
            }),
        }
    }

    /// Gets the [TypeId] of the underlying view.
    pub fn entity_type(&self) -> TypeId {
        self.entity.entity_type
    }

    /// The [`EntityId`] of this view.
    pub fn entity_id(&self) -> EntityId {
        self.entity.entity_id()
    }

    #[cfg_attr(target_family = "wasm", inline(never))]
    fn render_erased(&self, window: &mut Window, cx: &mut App) -> AnyElement {
        crate::fast::dependencies::render_next(&mut cx.entities, self.entity.entity_id());
        (self.render)(self.entity.clone(), window, cx)
    }
}

impl PartialEq for AnyView {
    fn eq(&self, other: &Self) -> bool {
        self.entity == other.entity
    }
}

impl Eq for AnyView {}

/// `AnyView` is the type-erased [`View`]: its `render` is a function pointer rather
/// than a concrete type, but it participates in the reactive graph exactly like any
/// other view via [`ViewElement`].
impl View for AnyView {
    fn entity_id(&self) -> Option<EntityId> {
        Some(self.entity.entity_id())
    }

    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        self.render_erased(window, cx)
    }
}

impl<V: 'static + Render> IntoElement for Entity<V> {
    type Element = ErasedViewElement;

    fn into_element(self) -> Self::Element {
        AnyView::from(self).into_element()
    }
}

impl IntoElement for AnyView {
    type Element = ErasedViewElement;

    fn into_element(self) -> Self::Element {
        crate::fast::splice::rebuildable(self)
    }
}

/// A weak, dynamically-typed view handle.
pub struct AnyWeakView {
    entity: AnyWeakEntity,
    render: fn(AnyEntity, &mut Window, &mut App) -> AnyElement,
    view_type_name: &'static str,
}

impl AnyWeakView {
    /// Upgrade to a strong `AnyView` handle, if the view is still alive.
    pub fn upgrade(&self) -> Option<AnyView> {
        let entity = self.entity.upgrade()?;
        Some(AnyView {
            entity,
            render: self.render,
            view_type_name: self.view_type_name,
        })
    }
}

impl<V: 'static + Render> From<WeakEntity<V>> for AnyWeakView {
    fn from(view: WeakEntity<V>) -> Self {
        AnyWeakView {
            entity: view.into(),
            render: any_view::render::<V>,
            view_type_name: type_name::<V>(),
        }
    }
}

impl PartialEq for AnyWeakView {
    fn eq(&self, other: &Self) -> bool {
        self.entity == other.entity
    }
}

impl std::fmt::Debug for AnyWeakView {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AnyWeakView")
            .field("entity_id", &self.entity.entity_id)
            .finish_non_exhaustive()
    }
}

mod any_view {
    use crate::{AnyElement, AnyEntity, App, Entity, IntoElement, Render, Window};
    use std::{any::TypeId, marker::PhantomData};

    #[cfg_attr(target_family = "wasm", inline(never))]
    fn assert_entity_type(entity: &AnyEntity, expected: TypeId) {
        assert_eq!(entity.entity_type, expected, "AnyView type mismatch");
    }

    pub(crate) fn render<V: 'static + Render>(
        entity: AnyEntity,
        window: &mut Window,
        cx: &mut App,
    ) -> AnyElement {
        assert_entity_type(&entity, TypeId::of::<V>());
        Entity::<V> {
            any_entity: entity,
            entity_type: PhantomData,
        }
        .update(cx, |view, cx| view.render(window, cx).into_any_element())
    }
}

/// A renderable that participates in GPUI's reactive graph — the unifying model
/// behind [`Render`] and [`RenderOnce`].
///
/// When `entity_id()` returns `Some`, that id becomes the view's identity: it gets
/// a unique element-id space (so internal `use_state` / `.id(..)` never collide
/// across siblings) and `cx.notify()` on that entity re-renders only this view's
/// subtree. `None` behaves like a stateless component.
///
/// You rarely implement `View` directly. `Entity<T: Render>` and any `T: RenderOnce`
/// get a blanket impl below; implement it by hand only when a component needs both
/// parent-supplied props *and* a backing entity for identity.
pub trait View: 'static + Sized {
    /// This view's identity, if it has one. A view typically holds the backing
    /// entity as a field and returns its [`EntityId`] here.
    ///
    /// The id becomes this view's [`ElementId`], so two views keyed on the same
    /// entity must not be rendered at the same position in the element tree
    /// (e.g. as siblings under the same parent): their internal element state
    /// (`use_state`, scroll offsets, etc.) would silently collide. Nesting is
    /// fine — the id is scoped by the parent path.
    fn entity_id(&self) -> Option<EntityId>;

    /// Render this view into an element tree, consuming `self`.
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement;
}

/// A stateless component (`RenderOnce`) is a `View` with no identity.
impl<T: RenderOnce> View for T {
    fn entity_id(&self) -> Option<EntityId> {
        None
    }

    #[inline]
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        RenderOnce::render(self, window, cx)
    }
}

/// An entity that renders itself (`Render`) is a `View` keyed on its own id.
impl<T: Render> View for Entity<T> {
    fn entity_id(&self) -> Option<EntityId> {
        Some(Entity::entity_id(self))
    }

    #[inline]
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        crate::fast::dependencies::render_next(&mut cx.entities, self.entity_id());
        self.update(cx, |this, cx| {
            Render::render(this, window, cx).into_any_element()
        })
    }
}

impl<T: Render> Entity<T> {
    /// Embed this entity as a cached [`ViewElement`] laid out at `style`.
    ///
    /// The rendered subtree is reused until the entity is notified (or the
    /// cached bounds / text style change). Caching requires a definite size:
    /// a cached view is laid out from `style` and is *not* measured from its
    /// contents. Use [`ViewElement::new`] (or `.child(entity)`) for the
    /// uncached case.
    #[track_caller]
    pub fn cached(self, style: StyleRefinement) -> ViewElement<Entity<T>> {
        ViewElement(crate::fast::splice::cached(self.into(), style), PhantomData)
    }
}

/// The element type for [`View`] implementations. Wraps a `View` and hooks it
/// into layout, prepaint, and paint. Constructed via [`ViewElement::new`].
/// It draws as an [`ErasedViewElement`], so that all views share one element.
#[doc(hidden)]
pub struct ViewElement<V: View>(ErasedViewElement, PhantomData<fn(V)>);

impl<V: View> ViewElement<V> {
    /// Wrap a [`View`] as an element.
    #[track_caller]
    pub fn new(view: V) -> Self {
        unsafe fn drop_slot<V>(ptr: *mut u8) {
            unsafe { std::ptr::drop_in_place(ptr.cast::<Option<V>>()) };
        }
        unsafe fn render_once<V: View>(
            ptr: *mut u8,
            window: &mut Window,
            cx: &mut App,
        ) -> Option<AnyElement> {
            let slot = unsafe { &mut *ptr.cast::<Option<V>>() };
            Some(slot.take()?.render(window, cx).into_any_element())
        }

        let entity_id = view.entity_id();
        let drop_fn = std::mem::needs_drop::<Option<V>>().then_some(drop_slot::<V> as _);
        let slot = Some(view);
        // SAFETY: `slot` matches `Layout::new::<Option<V>>()` and is forgotten on normal return.
        let element = unsafe {
            alloc_once_view(
                Layout::new::<Option<V>>(),
                (&slot as *const Option<V>).cast::<u8>(),
                drop_fn,
                render_once::<V>,
                type_name::<V>(),
                entity_id,
            )
        };
        std::mem::forget(slot);
        Self(element, PhantomData)
    }
}

#[cfg_attr(target_family = "wasm", inline(never))]
#[track_caller]
unsafe fn alloc_once_view(
    layout: Layout,
    src: *const u8,
    drop: Option<unsafe fn(*mut u8)>,
    render: unsafe fn(*mut u8, &mut Window, &mut App) -> Option<AnyElement>,
    name: &'static str,
    entity_id: Option<EntityId>,
) -> ErasedViewElement {
    let (ptr, valid) = crate::window::with_element_arena(|arena| {
        let ptr = arena.alloc_slot(layout);
        // SAFETY: `alloc_slot` returns an aligned buffer of `layout.size()` bytes for `src`.
        unsafe { std::ptr::copy_nonoverlapping(src, ptr, layout.size()) };
        (ptr, arena.push_element(ptr, drop))
    });
    ErasedViewElement::new(ErasedView::Once(ptr, valid, render), name, entity_id)
}

impl<V: View> IntoElement for ViewElement<V> {
    type Element = ErasedViewElement;

    fn into_element(self) -> ErasedViewElement {
        self.0
    }
}

/// How an [`ErasedViewElement`] renders its view.
pub(crate) enum ErasedView {
    /// An entity, rendered through its [`AnyView`].
    Entity(AnyView),
    /// Any other view, held in the element arena and rendered once via a type-erased callback.
    Once(
        *mut u8,
        Rc<Cell<bool>>,
        unsafe fn(*mut u8, &mut Window, &mut App) -> Option<AnyElement>,
    ),
}

impl ErasedView {
    pub(crate) fn render(self, window: &mut Window, cx: &mut App) -> AnyElement {
        match self {
            ErasedView::Entity(view) => view.render_erased(window, cx),
            ErasedView::Once(ptr, valid, render) => {
                crate::arena::validate_flag(&valid);
                // SAFETY: `valid` is live, so `ptr` points to the initialized `Option<V>`.
                unsafe { render(ptr, window, cx) }.unwrap_or_else(|| Empty.into_any_element())
            }
        }
    }
}

/// The element that every [`ViewElement`] draws as, whatever the type of its
/// view.
#[doc(hidden)]
pub struct ErasedViewElement {
    pub(crate) view: Option<ErasedView>,
    /// The view's type, which keys the element state of a view without an
    /// entity.
    pub(crate) type_name: &'static str,
    pub(crate) entity_id: Option<EntityId>,
    /// The style the view is cached at. Only entity-backed views are cached:
    /// [`Context::notify`] is the contract that busts the cache. Set through
    /// [`Entity::cached`] or [`AnyView::cached`].
    pub(crate) cached_style: Option<StyleRefinement>,
    pub(crate) rebuild: crate::fast::splice::RebuildHandle,
    #[cfg(debug_assertions)]
    source: &'static core::panic::Location<'static>,
}

impl ErasedViewElement {
    #[track_caller]
    pub(crate) fn new(view: ErasedView, name: &'static str, id: Option<EntityId>) -> Self {
        ErasedViewElement {
            view: Some(view),
            type_name: name,
            entity_id: id,
            cached_style: None,
            rebuild: crate::fast::splice::RebuildHandle::default(),
            #[cfg(debug_assertions)]
            source: core::panic::Location::caller(),
        }
    }
}

impl Element for ErasedViewElement {
    type RequestLayoutState = crate::fast::retained::ViewLayoutState;
    type PrepaintState = crate::fast::retained::ViewPrepaintState;

    fn id(&self) -> Option<ElementId> {
        self.entity_id.map(ElementId::View)
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        #[cfg(debug_assertions)]
        return Some(self.source);

        #[cfg(not(debug_assertions))]
        return None;
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        crate::fast::retained::request_view_layout(self, _id, window, cx)
    }

    fn prepaint(
        &mut self,
        global_id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        element: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        crate::fast::retained::prepaint_view(self, global_id, bounds, element, window, cx)
    }

    fn paint(
        &mut self,
        global_id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        element: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        crate::fast::retained::paint_view(self, global_id, element, window, cx)
    }
}

/// A view that renders nothing
pub struct EmptyView;

impl Render for EmptyView {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        Empty
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{AppContext as _, Application, HeadlessPlatform, WindowOptions};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct TrackedView {
        drops: Arc<AtomicUsize>,
        renders: Arc<AtomicUsize>,
    }

    impl Drop for TrackedView {
        fn drop(&mut self) {
            self.drops.fetch_add(1, Ordering::SeqCst);
        }
    }

    impl RenderOnce for TrackedView {
        fn render(self, _window: &mut Window, _cx: &mut App) -> impl IntoElement {
            self.renders.fetch_add(1, Ordering::SeqCst);
            Empty
        }
    }

    struct TrackedEntityView {
        renders: Arc<AtomicUsize>,
    }

    impl Render for TrackedEntityView {
        fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            self.renders.fetch_add(1, Ordering::SeqCst);
            Empty
        }
    }

    #[test]
    fn view_element_unrendered_drops_once_on_arena_clear() {
        let drops = Arc::new(AtomicUsize::new(0));
        let renders = Arc::new(AtomicUsize::new(0));

        let element = ViewElement::new(TrackedView {
            drops: drops.clone(),
            renders: renders.clone(),
        });
        drop(element);
        assert_eq!(drops.load(Ordering::SeqCst), 0);

        crate::window::with_element_arena(|arena| arena.clear());
        assert_eq!(drops.load(Ordering::SeqCst), 1);
        assert_eq!(renders.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn view_element_renders_once_and_does_not_double_drop() {
        let drops = Arc::new(AtomicUsize::new(0));
        let renders = Arc::new(AtomicUsize::new(0));

        let app =
            Application::with_platform(HeadlessPlatform::new(32, 24, 1.0)).run_embedded(|_| {});
        app.update(|cx| {
            let handle = cx
                .open_window(WindowOptions::default(), |_, cx| cx.new(|_| EmptyView))
                .unwrap();
            let view = ViewElement::new(TrackedView {
                drops: drops.clone(),
                renders: renders.clone(),
            })
            .into_element();

            cx.update_window(handle.into(), |_, window, cx| {
                let _ = view.view.unwrap().render(window, cx);
            })
            .unwrap();
        });

        assert_eq!(renders.load(Ordering::SeqCst), 1);
        assert_eq!(drops.load(Ordering::SeqCst), 1);

        crate::window::with_element_arena(|arena| arena.clear());
        assert_eq!(drops.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn any_view_renders_entity_through_erased_path() {
        let renders = Arc::new(AtomicUsize::new(0));
        let app =
            Application::with_platform(HeadlessPlatform::new(32, 24, 1.0)).run_embedded(|_| {});
        app.update(|cx| {
            let handle = cx
                .open_window(WindowOptions::default(), |_, cx| cx.new(|_| EmptyView))
                .unwrap();
            let entity = cx.new(|_| TrackedEntityView {
                renders: renders.clone(),
            });
            let any_view = AnyView::from(entity);

            cx.update_window(handle.into(), |_, window, cx| {
                let _ = ErasedView::Entity(any_view).render(window, cx);
            })
            .unwrap();
        });

        assert_eq!(renders.load(Ordering::SeqCst), 1);
    }
}
