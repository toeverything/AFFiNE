import { TableDataManager } from '@blocksuite/affine/blocks/table';
import type { NoteBlockModel, TableBlockModel } from '@blocksuite/affine/model';
import { type Store, Text } from '@blocksuite/affine/store';

import { placeChart } from '../../components/spreadsheet/canvas-charts';
import { createSheetChart } from '../../components/spreadsheet/chart-model';
import { importSpreadsheetCsv } from '../../components/spreadsheet/csv';
import { sheetMap } from '../../components/spreadsheet/model';
import type { DocCreateOptions } from '../../modules/doc/types';
import { chartBlockFlavour } from './model';
import { defaultTableChart } from './table-source';

export const chartExampleTitle = 'Découvrir les graphiques';

function paragraph(store: Store, parent: string, value: string, type = 'text') {
  const text = new Text(
    value
      .split('**')
      .map((insert, index) =>
        index % 2 ? { insert, attributes: { bold: true } } : { insert }
      )
  );
  store.addBlock('affine:paragraph', { type, text }, parent);
}

function addOrdersTable(store: Store, note: string) {
  const id = store.addBlock('affine:table', {}, note);
  const table = store.getModelById(id) as TableBlockModel;
  const manager = new TableDataManager(table);
  manager.addNColumn(2);
  const orders = [
    ['Canal', 'Commandes'],
    ['Boutique', '9'],
    ['En ligne', '6'],
    ['Marché', '3'],
  ];
  orders.forEach((values, index) => {
    const row = manager.addRow(index - 1);
    manager.columns$.value.forEach(({ columnId }, column) => {
      table.props.cells[`${row}:${columnId}`].text.insert(values[column], 0);
    });
  });
  const options = defaultTableChart(store, 'donut', id);
  if (!options) throw new Error('Tableau de l’exemple indisponible.');
  store.addBlock(
    chartBlockFlavour,
    {
      tableChart: {
        ...options,
        title: 'Commandes par canal',
        style: { palette: 'colorful', labels: 'value', legend: true },
      },
    },
    note
  );
}

export function chartExampleOptions(): DocCreateOptions {
  return {
    title: chartExampleTitle,
    primaryMode: 'page',
    docProps: {
      paragraph: { type: 'h2', text: new Text('Du tableur au graphique') },
      onStoreLoad(store, { noteId }) {
        const note = store.getModelById(noteId) as NoteBlockModel;
        store.updateBlock(note, { xywh: '[0,0,500,420]' });
        const map = sheetMap({ doc: { yDoc: store.spaceDoc } });
        importSpreadsheetCsv(
          map,
          'Mois;Ventes\nJanvier;12\nFévrier;18\nMars;15'
        );
        const key = createSheetChart(map);
        placeChart(map, key, 'sheet', [192, 326], 360, 248);
        paragraph(
          store,
          noteId,
          'Ouvre **Données** sur le graphique ci-dessous. Sur la ligne **B3**, remplace 18 par 24 et valide avec Entrée. Reviens à **Graphique** pour voir la barre de février monter.'
        );
        store.addBlock(chartBlockFlavour, { sheetChart: key }, noteId);
        paragraph(
          store,
          noteId,
          'Passe en mode **Tableur** en haut du document. Tu retrouveras 24 en B3 et le même graphique sous les cellules. Dans **Réglages → Style**, essaie la courbe. Sur le canevas, la carte des commandes se trouve à droite.'
        );

        const page = store.root;
        if (!page) throw new Error('Page de l’exemple indisponible.');
        const orders = store.addBlock(
          'affine:note',
          { xywh: '[536,0,500,580]', index: 'a1' },
          page
        );
        paragraph(store, orders, 'D’un tableau de note au graphique', 'h2');
        paragraph(
          store,
          orders,
          'Double-clique sur la quantité de la ligne **En ligne**, remplace 6 par 10 et clique hors du tableau. La part correspondante grandit dans l’anneau.'
        );
        addOrdersTable(store, orders);
        paragraph(
          store,
          orders,
          'Pour partir d’une liste ou de post-it, reporte les libellés et les nombres dans deux colonnes d’un tableau. Sur une ligne vide, tape **/graphique** et choisis **Graphique d’un tableau**. Dans **Réglages → Données**, choisis le tableau et les colonnes.'
        );

        const guide = store.addBlock(
          'affine:note',
          { xywh: '[0,960,1036,380]', index: 'a2' },
          page
        );
        paragraph(store, guide, 'Essayer un import', 'h2');
        paragraph(
          store,
          guide,
          'Dans le Tableur, ouvre **Coller des données**, puis **Charger l’exemple**. Clique sur **Importer en A1**. Les ventes de mars passent à 21. Tu peux aussi coller deux colonnes copiées depuis ton propre tableur.'
        );
        paragraph(
          store,
          guide,
          'Pour ton fichier, ouvre le menu **…** du document en mode Tableur et choisis **Importer un CSV**. Clique ensuite sur **Insérer un graphique**. Dans **Réglages → Données**, les mois correspondent ici à A2:A4 et les ventes à B2:B4. Étends ces plages si tu ajoutes des lignes.'
        );
        paragraph(store, guide, 'Sur le canevas', 'h2');
        paragraph(
          store,
          guide,
          'Passe en mode **Edgeless** en haut du document. Double-clique dans la carte de l’anneau. Dans **Données**, modifie le nombre de commandes de Boutique. Tu retrouveras ce nombre dans le tableau en mode Note.'
        );
        paragraph(
          store,
          guide,
          'Pour créer ton propre graphique sur le canevas, ajoute un tableau dans une note. Dans la barre du bas, choisis **Insérer un graphique → Graphique d’un tableau**. Sélectionne la source, les catégories et les valeurs, puis **Insérer**.'
        );
        paragraph(
          store,
          guide,
          'L’option **Graphique du tableur** trace les cellules du document depuis la note ou le canevas. Pour réutiliser un graphique existant, clique sur **Insérer dans la note** sous le graphique du Tableur. Pour le canevas, ouvre le menu **…** du graphique puis **Placer sur le canevas**.'
        );
      },
    },
  };
}
