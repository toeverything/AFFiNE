import {
  type StoreExtensionContext,
  StoreExtensionProvider,
} from '@blocksuite/affine/ext-loader';
import {
  type GfxCommonBlockProps,
  GfxCompatible,
} from '@blocksuite/affine/std/gfx';
import {
  BlockModel,
  BlockSchemaExtension,
  defineBlockSchema,
} from '@blocksuite/affine/store';

import type { ChartOptions } from '../../components/spreadsheet/chart-model';
import type { OwnChartOptions } from '../../components/spreadsheet/chart-own-data';
import type { TableChartOptions } from './table-source';

export const chartBlockFlavour = 'affine:chart';

// sheetChart points to a shared chart in the document. linkedChart stores
// ranges chosen directly in a note. Both read cells from the same spreadsheet.
export type ChartBlockProps = {
  sheetChart: string;
  tableChart: TableChartOptions | null;
  sourceMode?: 'own' | 'sheet' | 'table' | null;
  ownChart?: OwnChartOptions | null;
  linkedChart?: ChartOptions | null;
};

type ChartModelProps = ChartBlockProps & Omit<GfxCommonBlockProps, 'scale'>;

export class ChartBlockModel extends GfxCompatible<ChartModelProps>(
  BlockModel
) {}

export const ChartBlockSchema = defineBlockSchema({
  flavour: chartBlockFlavour,
  props: (): ChartModelProps => ({
    xywh: '[0,0,480,320]',
    index: 'a0',
    lockedBySelf: false,
    rotate: 0,
    sheetChart: '',
    tableChart: null,
    sourceMode: null,
    ownChart: null,
    linkedChart: null,
  }),
  metadata: {
    version: 1,
    role: 'content',
    parent: ['affine:note', 'affine:surface'],
    children: [],
  },
  toModel: () => new ChartBlockModel(),
});

export class ChartStoreExtension extends StoreExtensionProvider {
  override name = 'affine-chart-store';

  override setup(context: StoreExtensionContext) {
    super.setup(context);
    context.register(BlockSchemaExtension(ChartBlockSchema));
  }
}
