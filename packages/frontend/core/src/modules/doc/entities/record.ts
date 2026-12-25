import type { DocMode } from '@blocksuite/affine/model';
import type { DocMeta } from '@blocksuite/affine/store';
import { Entity, LiveData } from '@toeverything/infra';

import type { DocProperties } from '../../db';
import type { DocPropertiesStore } from '../stores/doc-properties';
import type { DocsStore } from '../stores/docs';

/**
 * # DocRecord
 *
 * Some data you can use without open a doc.
 */
export class DocRecord extends Entity<{ id: string; draftMode?: DocMode }> {
  id: string = this.props.id;
  constructor(
    private readonly docsStore: DocsStore,
    private readonly docPropertiesStore: DocPropertiesStore
  ) {
    super();
  }

  meta$ = this.props.draftMode
    ? new LiveData<Partial<DocMeta>>({ id: this.id })
    : LiveData.from<Partial<DocMeta>>(this.docsStore.watchDocMeta(this.id), {});

  properties$ = this.props.draftMode
    ? new LiveData<DocProperties>({
        id: this.id,
        primaryMode: this.props.draftMode,
      })
    : LiveData.from<DocProperties>(
        this.docPropertiesStore.watchDocProperties(this.id),
        { id: this.id }
      );

  property$(propertyId: string) {
    return this.properties$.selector(p => p[propertyId]) as LiveData<
      string | undefined | null
    >;
  }

  customProperty$(propertyId: string) {
    return this.properties$.selector(
      p => p['custom:' + propertyId]
    ) as LiveData<string | undefined | null>;
  }

  setCustomProperty(propertyId: string, value: string) {
    this.updateProperties({
      ['custom:' + propertyId]: value,
    });
  }

  getProperties() {
    if (this.props.draftMode) return this.properties$.value;
    return this.docPropertiesStore.getDocProperties(this.id);
  }

  updateProperties(properties: Partial<DocProperties>) {
    if (this.props.draftMode) {
      this.properties$.next({ ...this.properties$.value, ...properties });
      return;
    }
    this.docPropertiesStore.updateDocProperties(this.id, properties);
  }

  setProperty<Key extends keyof DocProperties>(
    propertyId: Key,
    value: DocProperties[Key]
  ) {
    this.updateProperties({
      [propertyId]: value,
    });
  }

  setMeta(meta: Partial<DocMeta>): void {
    if (this.props.draftMode) {
      this.meta$.next({ ...this.meta$.value, ...meta });
      return;
    }
    this.docsStore.setDocMeta(this.id, meta);
  }

  primaryMode$: LiveData<DocMode> = this.properties$.map(p =>
    p.primaryMode === 'edgeless' ? 'edgeless' : 'page'
  );

  setPrimaryMode(mode: DocMode) {
    if (this.props.draftMode)
      return this.updateProperties({ primaryMode: mode });
    return this.docsStore.setDocPrimaryModeSetting(this.id, mode);
  }

  getPrimaryMode() {
    if (this.props.draftMode) return this.primaryMode$.value;
    return this.docsStore.getDocPrimaryModeSetting(this.id);
  }

  moveToTrash() {
    return this.docsStore.applyDocLifecycle(this.id, 'trash');
  }

  restoreFromTrash() {
    return this.docsStore.applyDocLifecycle(this.id, 'restore');
  }

  deletePermanently() {
    return this.docsStore.applyDocLifecycle(this.id, 'delete');
  }

  title$ = this.meta$.map(meta => meta.title ?? '');

  trash$ = this.meta$.map(meta => meta.trash ?? false);

  createdAt$ = this.meta$.map(meta => meta.createDate);

  updatedAt$ = this.meta$.map(meta => meta.updatedDate);

  createdBy$ = this.property$('createdBy');

  updatedBy$ = this.property$('updatedBy');

  setCreatedAt(createdAt: number) {
    this.setMeta({ createDate: createdAt });
  }

  setUpdatedAt(updatedAt: number) {
    this.setMeta({ updatedDate: updatedAt });
  }

  setCreatedBy(createdBy: string) {
    this.setProperty('createdBy', createdBy);
  }

  setUpdatedBy(updatedBy: string) {
    this.setProperty('updatedBy', updatedBy);
  }
}
