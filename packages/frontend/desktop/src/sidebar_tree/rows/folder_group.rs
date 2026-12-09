//! A collection or tag link of a folder (`NavigationPanelCollectionNode` and
//! `NavigationPanelTagNode` below a folder of `0.27.5`).

use affine_client::organize::LinkKind;
use affine_i18n::Key;
use ui::IntoElement;

use super::{NodeIcon, RowPresentation, SidebarRowKey};
use crate::{
    COLLECTION_ICON_SVG,
    doc_store::{DesktopDocStore, DocViews},
    sidebar::TreeTarget,
    split_view::DesktopRoute,
};

impl RowPresentation<'_, '_> {
    /// The row of the link `link_id` to the target at `index` of `kind`. It shows the current
    /// name and color of the target and opens it on a click.
    pub(super) fn folder_group(
        &self,
        (store, views): (&DesktopDocStore, &DocViews),
        link_id: &str,
        (kind, index): (LinkKind, usize),
        depth: usize,
        favorite_path: &[String],
    ) -> ui::AnyElement {
        let target = match kind {
            LinkKind::Collection => store.collections.get(index).map(|collection| {
                (
                    NodeIcon::Svg(COLLECTION_ICON_SVG),
                    collection.name.clone(),
                    DesktopRoute::Collection(collection.id.clone()),
                )
            }),
            LinkKind::Tag | LinkKind::Doc => views.tags.get(index).map(|tag| {
                (
                    NodeIcon::Dot(tag.color(self.theme())),
                    tag.definition.name.clone(),
                    DesktopRoute::Tag(tag.definition.id.clone()),
                )
            }),
        };
        let Some((icon, name, route)) = target else {
            return ui::div().into_any_element();
        };
        let key = SidebarRowKey::FolderGroup {
            link_id: link_id.to_owned(),
            favorite_path: favorite_path.to_vec(),
        };
        let snap_id = if favorite_path.is_empty() {
            ui::snap_id!("desktop.sidebar.fgroup.{link_id}")
        } else {
            ui::snap_id!(
                "desktop.sidebar.fav_fgroup.{}.{link_id}",
                favorite_path.join(".")
            )
        };
        let name = if name.is_empty() {
            Key::ShellWorkbenchUntitled.t(self.locale).to_owned()
        } else {
            name
        };
        let row = self.node(
            &key,
            snap_id,
            self.group_icon(&route, icon),
            name,
            depth,
            None,
            self.active_route == &route,
        );
        let row = self.bind_route_open(row, route.clone(), false);
        let target = TreeTarget::FolderLink {
            link_id: link_id.to_owned(),
            route,
        };
        self.actions(row, &key, target, false).into_any_element()
    }
}
