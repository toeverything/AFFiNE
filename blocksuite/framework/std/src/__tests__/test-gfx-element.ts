import type { SerializedXYWH } from '@blocksuite/global/gfx';
import * as Y from 'yjs';

import {
  convert,
  derive,
  field,
  GfxGroupLikeElementModel,
  GfxLocalElementModel,
  type GfxModel,
  GfxPrimitiveElementModel,
} from '../gfx/index.js';

export class TestShapeElement extends GfxPrimitiveElementModel {
  get type() {
    return 'testShape';
  }

  @field()
  accessor rotate: number = 0;

  @field()
  accessor xywh: SerializedXYWH = '[0,0,10,10]';

  @convert(val => {
    if (['rect', 'triangle'].includes(val)) {
      return val;
    }

    return 'rect';
  })
  @derive(val => {
    if (val === 'triangle') {
      return {
        rotate: 0,
      };
    }

    return {};
  })
  @field()
  accessor shapeType: 'rect' | 'triangle' = 'rect';
}

export class TestGroupElement extends GfxGroupLikeElementModel {
  @field()
  accessor children: Y.Map<boolean> = new Y.Map();

  override rotate: number = 0;

  get type() {
    return 'testGroup';
  }

  addChild(element: GfxModel) {
    this.children.set(element.id, true);
    this.setChildIds(Array.from(this.children.keys()), true);
  }

  removeChild(element: GfxModel) {
    this.children.delete(element.id);
    this.setChildIds(Array.from(this.children.keys()), true);
  }
}

export class TestLocalElement extends GfxLocalElementModel {
  override type: string = 'testLocal';
}
