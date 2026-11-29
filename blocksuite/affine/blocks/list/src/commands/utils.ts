import type { ListBlockModel } from '@blocksuite/affine-model';
import { correctNumberedListsOrderToPrev } from '@blocksuite/affine-shared/utils';
import type { Store } from '@blocksuite/store';

export { correctNumberedListsOrderToPrev };

export function correctListOrder(doc: Store, model: ListBlockModel) {
  // old numbered list has no order
  if (model.props.type === 'numbered' && !Number.isInteger(model.props.order)) {
    correctNumberedListsOrderToPrev(doc, model, false);
  }
  // if list is not numbered, order should be null
  if (model.props.type !== 'numbered') {
    model.props.order = null;
  }
}
