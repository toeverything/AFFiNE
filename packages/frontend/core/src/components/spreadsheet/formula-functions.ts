export const formulaLibrary = {
  SOMME: { alias: 'SUM', label: 'Additionner les valeurs', args: 'plage' },
  MOYENNE: { alias: 'AVERAGE', label: 'Calculer la moyenne', args: 'plage' },
  MIN: { alias: 'MIN', label: 'Trouver le minimum', args: 'plage' },
  MAX: { alias: 'MAX', label: 'Trouver le maximum', args: 'plage' },
  NB: { alias: 'COUNT', label: 'Compter les nombres', args: 'plage' },
  NBVAL: {
    alias: 'COUNTA',
    label: 'Compter les cellules remplies',
    args: 'plage',
  },
  'NB.SI': {
    alias: 'COUNTIF',
    label: 'Compter selon un critère',
    args: 'plage; critère',
  },
  'SOMME.SI': {
    alias: 'SUMIF',
    label: 'Additionner selon un critère',
    args: 'plage; critère; plage à sommer',
  },
  SI: {
    alias: 'IF',
    label: 'Choisir selon une condition',
    args: 'condition; si vrai; si faux',
  },
  SIERREUR: {
    alias: 'IFERROR',
    label: 'Remplacer un résultat en erreur',
    args: 'valeur; si erreur',
  },
  ET: {
    alias: 'AND',
    label: 'Vérifier toutes les conditions',
    args: 'condition; condition',
  },
  OU: {
    alias: 'OR',
    label: 'Vérifier au moins une condition',
    args: 'condition; condition',
  },
  ARRONDI: {
    alias: 'ROUND',
    label: 'Arrondir un nombre',
    args: 'nombre; décimales',
  },
  ABS: { alias: 'ABS', label: 'Obtenir la valeur absolue', args: 'nombre' },
  CONCAT: {
    alias: 'CONCATENATE',
    label: 'Assembler du texte',
    args: 'texte; texte',
  },
} as const;

export type FormulaName = keyof typeof formulaLibrary;

export const formulaNames = new Map<string, FormulaName>(
  (Object.keys(formulaLibrary) as FormulaName[]).flatMap(name => [
    [name, name] as const,
    [formulaLibrary[name].alias, name] as const,
  ])
);
