use crate::InspectorElementId;
use crate::arena::ArenaBox;
use crate::{
    AnyElement, AnyEntity, AnyWeakEntity, App, Bounds, Context, Element, ElementId, Entity,
    EntityId, GlobalElementId, IntoElement, LayoutId, Pixels, Render, RenderOnce, StyleRefinement,
    WeakEntity,
};
use crate::{Empty, Window};
use anyhow::Result;
use std::{
    any::{TypeId, type_name},
    fmt,
    marker::PhantomData,
};

/// A dynamically-typed view handle that can be downcast to a specific `Entity<V>`.
///
/// This is the type-erased counterpart to [`ViewElement`]: it holds an entity plus
/// a function pointer to its render, and is itself a [`View`], so embedding it as an
/// element goes through the same [`ViewElement`] machinery as any other view.
#[derive(Clone, Debug)]
pub struct AnyView {
    entity: AnyEntity,
    render: fn(&AnyView, &mut Window, &mut App) -> AnyElement,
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
        (self.render)(&self, window, cx)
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
    render: fn(&AnyView, &mut Window, &mut App) -> AnyElement,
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
    use crate::{AnyElement, AnyView, App, IntoElement, Render, Window};

    pub(crate) fn render<V: 'static + Render>(
        view: &AnyView,
        window: &mut Window,
        cx: &mut App,
    ) -> AnyElement {
        let view = view.clone().downcast::<V>().unwrap();
        crate::fast::dependencies::render_next(&mut cx.entities, view.entity_id());
        view.update(cx, |view, cx| view.render(window, cx).into_any_element())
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
        let entity_id = view.entity_id();
        let mut view = Some(view);
        let render = crate::window::with_element_arena(|arena| {
            arena.alloc(|| {
                move |window: &mut Window, cx: &mut App| {
                    Some(view.take()?.render(window, cx).into_any_element())
                }
            })
        })
        .map(|render| render as &mut RenderOnceView);
        let view = ErasedView::Once(render);
        Self(
            ErasedViewElement::new(view, type_name::<V>(), entity_id),
            PhantomData,
        )
    }
}

impl<V: View> IntoElement for ViewElement<V> {
    type Element = ErasedViewElement;

    fn into_element(self) -> ErasedViewElement {
        self.0
    }
}

type RenderOnceView = dyn FnMut(&mut Window, &mut App) -> Option<AnyElement>;

/// How an [`ErasedViewElement`] renders its view.
pub(crate) enum ErasedView {
    /// An entity, rendered through its [`AnyView`].
    Entity(AnyView),
    /// Any other view, held in the element arena, as the element that draws
    /// it is, by a closure that renders it the first time it is called.
    Once(ArenaBox<RenderOnceView>),
}

impl ErasedView {
    pub(crate) fn render(self, window: &mut Window, cx: &mut App) -> AnyElement {
        match self {
            ErasedView::Entity(view) => (view.render)(&view, window, cx),
            ErasedView::Once(mut render) => render(window, cx).expect("a view renders once"),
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
