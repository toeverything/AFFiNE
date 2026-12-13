# Notes, tableur et graphiques

## Retrouver les commandes dans ta langue

Les commandes du tableur et des graphiques suivent la langue d’AFFiNE. Dans une interface en anglais, cherche **Spreadsheet** pour le tableur et **Settings → Data** pour les réglages des données. Choisis **Chart’s own data** pour un graphique autonome ou **Linked to spreadsheet** pour utiliser les cellules du document. Si la traduction de ces commandes manque dans ta langue, elles s’affichent en anglais.

Changer la langue ne traduit pas le contenu d’une note déjà créée. Les noms de séries, les données et les formules restent tels que tu les as saisis. Tu peux utiliser aussi bien `=SOMME(B2:B3)` que `=SUM(B2:B3)`.

## Essayer un exemple dans l’application

Sur Mac, dans l’espace local de démonstration, déplie **First Folder** dans la barre latérale et ouvre la page **Découvrir les graphiques**. Si elle a été créée en anglais, cherche **Explore charts**. Tu peux aussi retrouver la page en cherchant son titre dans la liste des documents. Elle contient un graphique **Ventes** alimenté par le tableur et un anneau **Commandes par canal** alimenté par un tableau de la note.

Dans le tableur de l’exemple, remplace **18** par **24** en **B3** et valide avec **Entrée**. Reviens à la note. Février affiche maintenant **24**. Tu peux fermer puis rouvrir le document pour retrouver ta modification. Utilise **… → Dupliquer** sur ordinateur pour faire tes propres essais dans une copie indépendante.

## Choisir une vue

| Vue                               | Pour quoi faire                                                  | Premier geste                                                                                            |
| --------------------------------- | ---------------------------------------------------------------- | -------------------------------------------------------------------------------------------------------- |
| **Note** ou **Page**              | Écrire un document avec du texte, des tableaux et des graphiques | Clique sur une ligne vide et écris. Tape `/` pour insérer un bloc.                                       |
| **Sans bordures** ou **Edgeless** | Disposer plusieurs notes et graphiques sur un canevas            | Utilise la barre du bas pour ajouter un élément. Double-clique dans une carte pour modifier son contenu. |
| **Tableur**                       | Saisir des données, calculer et tracer des séries                | Sélectionne une cellule puis saisis une valeur dans **Valeur ou formule**.                               |

Sur ordinateur, les trois vues se trouvent en haut du document. Sur téléphone, ouvre le menu **…** du document, puis touche **Page**, **Edgeless** ou **Tableur**. Quitte la lecture seule pour pouvoir modifier le contenu. Chaque document possède son propre tableur.

## Choisir les données d’un graphique dans une note sur Mac

Dans la note, ouvre **… → Insérer un graphique**. Tu peux aussi taper `/graphique` sur une ligne vide et choisir **Graphique**. Le mode actif apparaît sur la carte, à côté des onglets **Graphique** et **Données**. Pour le changer, ouvre **Réglages → Données → Source des données**.

Pour **sélectionner un graphique**, clique une fois sur le tracé ou sur une barre. Le bloc devient légèrement gris. Appuie sur **⌫** ou **Suppr** pour le supprimer, ou choisis **… → Supprimer le graphique** sur la carte. Les cellules du tableur restent intactes. **⌘Z** annule la suppression. Pour consulter un point du graphique, clique dessus une fois le bloc sélectionné.

### Données propres au graphique

1. Choisis **Données propres au graphique**. Dans le petit tableau, saisis par exemple **Janvier** dans **Libellé** et **17** dans **Valeur**.
2. Utilise **Ajouter une ligne** pour continuer. Vérifie l’aperçu et clique sur **Enregistrer**.
3. Pour modifier ensuite un nombre, ouvre l’onglet **Données** de la carte, saisis la nouvelle valeur et valide avec **Entrée**. Reviens à **Graphique** pour voir le résultat.

Ces lignes sont enregistrées dans la note avec le graphique. Tu peux modifier le tableur sans changer ces valeurs.

### Lié au tableur avec plusieurs séries

1. Dans le **Tableur** du même document, inscris les mois en colonne A, les recettes en B et les dépenses en C, à partir de la ligne 2.
2. Dans la note, ouvre **Réglages → Données** sur le graphique et choisis **Lié au tableur**. Indique `A2:A12` dans **Plage X**.
3. Dans **Séries (axe Y)**, saisis **Recettes** comme nom et `B2:B12` comme plage Y. Clique sur **Ajouter une série**, puis saisis **Dépenses** et `C2:C12`.
4. Clique sur **Enregistrer**. Modifie B3 dans le tableur et valide avec **Entrée**. De retour dans la note, vérifie le nouveau montant des recettes pour février. Tu peux aussi modifier les cellules source depuis l’onglet **Données** de la carte.

Les plages peuvent suivre une colonne ou une ligne. Pour trois mois disposés en ligne, utilise par exemple `B1:D1` pour X, puis `B2:D2` et `B3:D3` pour Y. Chaque paire X et Y doit comporter autant de cellules, dans la limite de 200 par plage.

Pour tracer un **nuage de points**, choisis **Réglages → Style → Nuage de points (XY)**, puis retourne dans **Données**. Dans chaque série, renseigne une **Plage X** numérique ou laisse-la vide pour utiliser la plage commune. Pour deux séries de deux points, essaie `D2:E2` avec `B2:B3`, puis `D3:E3` avec `C2:C3`.

**Changer de mode.** Enregistre tes modifications avant de changer de source. Les lignes et les plages déjà enregistrées restent disponibles quand tu reviens au mode précédent. Si la note contient un tableau AFFiNE, le menu d’insertion peut aussi proposer sa liaison existante, **Lié à un tableau de la note**.

## Insérer dans la note un graphique déjà créé dans le tableur

1. Ouvre le **Tableur** du document. Entre deux colonnes avec un en-tête, par exemple **Mois** en A1 et **Ventes** en B1. Saisis **Janvier** et **12** sur la ligne 2, puis **Février** et **18** sur la ligne 3.
2. Choisis **Insérer un graphique**. Le graphique apparaît sur la feuille. Pour choisir les cellules, ouvre **Réglages → Données** et indique `A2:A3` pour les catégories et `B2:B3` pour les valeurs.
3. Sur la carte du graphique, clique sur **Insérer dans la note**. La note s’ouvre sur le graphique. Tu peux aussi retrouver cette commande dans le menu **…** de la carte.
4. Retourne au **Tableur**, remplace B3 par **24** et valide. La note affiche **Février · 24**. Tu peux également modifier B3 depuis l’onglet **Données** de la carte. Les deux vues utilisent la même cellule.

Pour commencer depuis une ligne vide de la note, tape **/graphique**, puis choisis **Graphique du tableur**. Les réglages permettent de choisir les plages du tableur de ce document. Pour ajouter un mois après la dernière ligne de ta plage, étends les deux plages dans **Réglages → Données**.

### Retrouver le graphique sur un autre appareil

1. Connecte-toi à ton serveur AFFiNE. Dans la barre latérale, ouvre le sélecteur d’espaces de travail. À la création d’un espace, choisis ton serveur comme emplacement. Pour un espace qui porte déjà la mention **Local**, tu peux utiliser **Activer AFFiNE Sync** dans ses réglages pour le synchroniser.
2. Crée la note et son graphique dans cet espace. Sur le deuxième appareil, ouvre la même adresse du serveur, connecte-toi au même compte et ouvre la note dans l’espace partagé.
3. Garde la note ouverte sur le deuxième appareil. Sur le premier, modifie une cellule de la plage dans le **Tableur** et valide. Le point correspondant change dans la note ouverte. Tu peux aussi modifier cette valeur depuis l’onglet **Données** du graphique et la retrouver dans le tableur du premier appareil.

## Partir d’un tableau de note ou du canevas

- **Tableau de note ou base de données.** Mets les catégories dans une colonne et les nombres dans une autre. Sur une ligne vide, tape **/graphique → Graphique d’un tableau**. Choisis la source, la colonne des catégories et la colonne des valeurs. Dans l’exemple, modifier **En ligne** dans le tableau change la part correspondante de l’anneau.
- **Graphique déjà créé dans le tableur.** Ouvre le menu **… du graphique → Placer sur le canevas**. Le graphique apparaît directement sur le canevas. Ses boutons donnent accès aux données et aux réglages.
- **Nouveau graphique sur le canevas.** Dans la barre d’outils du bas, choisis **Insérer un graphique**, puis **Graphique autonome**, **Graphique du tableur** ou **Graphique d’un tableau**. Clique sur le graphique et fais glisser un coin pour le redimensionner. Tu peux aussi le déplacer en le faisant glisser sur le canevas. Pour exploiter des nombres écrits dans des post-it ou dans du texte libre, commence par les disposer dans les colonnes d’un tableau de la note.
- **Image à partager.** Dans le menu **…** du graphique, choisis **Exporter le graphique**. Choisis **Télécharger PNG** ou **Télécharger SVG**. L’option **Insérer une image dans la note** conserve l’apparence au moment de l’insertion. Utilise **Insérer dans la note** pour garder les cellules liées.

## Travailler dans le tableur

Pour créer directement un tableur, ouvre **Toutes les pages** et clique sur la flèche à côté de **Nouveau document**. Choisis **Nouveau tableur**. Pour travailler dans une note existante, clique sur **Tableur** en haut de la note.

- **Se déplacer.** Clique sur une cellule ou entre son adresse, par exemple `B12`, dans **Aller à une cellule** et valide. Sur ordinateur, tu retrouves ta sélection et ton défilement quand tu reviens de la note au tableur pendant la même session.
- **Calculer.** Dans **Valeur ou formule**, commence par `=` puis valide avec **Entrée**. Essaie `=SOMME(B2:B3)`, `=MOYENNE(B2:B3)` ou `=SI(B3>15;"Oui";"Non")`. Pour retrouver une fonction, tape ses premières lettres, par exemple `=SO`, sélectionne la suggestion avec les flèches et appuie sur **Tab**.
- **Cocher.** Sélectionne une cellule vide et clique sur **Case à cocher** dans la même rangée que **Coller des données**. Clique dans la case pour passer de **FAUX** à **VRAI**. Une cellule qui contient déjà 0, 1, FAUX ou VRAI peut aussi être convertie. Appuie de nouveau sur **Case à cocher** pour retirer le contrôle.
- **Mettre en forme.** Clique une fois sur une cellule. La barre flottante qui apparaît près de la cellule permet de choisir le gras, l’alignement et les couleurs du texte et du fond. Appuie sur **Échap** pour la masquer ou double-clique sur la cellule pour modifier sa valeur.

### Afficher une cellule ou le tableur dans une note

Dans une cellule de tableau de la note, choisis **Lier une cellule du tableur**, indique par exemple `B3`, puis **Lier**. La valeur affichée suit le tableur. Cliquer sur cette valeur ouvre la feuille à la bonne adresse. Tu peux aussi saisir `=TABLEUR(B3)` directement dans la cellule du tableau.

Sur ordinateur, en mode **Edgeless**, fais glisser l’icône du tableur depuis l’en-tête jusqu’au canevas pour y placer une grille modifiable. Fais glisser la poignée **⠿** pour déplacer la grille ou le coin inférieur droit pour changer sa taille. Double-clique sur une cellule pour en modifier la valeur.

## Importer, coller et exporter un CSV

| Action                         | Étapes                                                                                                                                                  | Résultat                                                                                                                                                                     |
| ------------------------------ | ------------------------------------------------------------------------------------------------------------------------------------------------------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Importer un fichier            | Ouvre le **Tableur**, puis le menu **… du document → Importer un CSV**. Choisis un fichier UTF-8 de 10 Mo maximum.                                      | Les lignes et les colonnes sont lues à partir de **A1**. Le point-virgule, la virgule et la tabulation sont reconnus.                                                        |
| Coller depuis un autre tableur | Copie tes lignes, clique sur **Coller des données**, colle le texte, relis les lignes puis clique sur **Importer en A1**.                               | Les cellules couvertes sont remplacées, les cellules hors de cette zone sont conservées. **Annuler** ferme la fenêtre avant toute modification.                              |
| Exporter                       | Dans le **Tableur**, ouvre **… du document → Exporter → Exporter en CSV**. Sur téléphone, **Exporter en CSV** se trouve directement dans le menu **…**. | Le fichier contient les valeurs affichées, y compris les résultats des formules et VRAI/FAUX. Les styles, les cases interactives et les graphiques restent dans le document. |

Pour conserver tes données actuelles pendant un essai d’import, crée d’abord un nouveau document. Si des cellules sont très éloignées, l’export produit **Tableur-cellules.csv** en français ou **Spreadsheet-cells.csv** en anglais, avec une adresse par ligne. Garde le nom du fichier lors du réimport pour retrouver les valeurs à leurs adresses d’origine. Les deux formats fonctionnent même si tu as changé la langue d’AFFiNE entre-temps.

### Sauvegarder le document complet

Sur ordinateur, ouvre **… → Exporter** et choisis l’option **Snapshot**. Elle télécharge une archive `.bs.zip` qui conserve la note, les cellules, les formules et les liens des graphiques. Pour la restaurer, ouvre **… → Importer → Snapshot**, choisis l’archive et termine l’import. La copie restaurée peut être modifiée indépendamment du document d’origine.

## Lire et régler un graphique

- **Graphique** affiche le tracé. **Données** affiche les lignes utilisées et permet de modifier les cellules éditables.
- **Réglages → Données** permet de choisir la source ou les plages, de trier, de regrouper et de filtrer. Vérifie les plages et les filtres si le tracé semble vide.
- **Réglages → Style** permet de choisir la représentation, les couleurs, la légende et les étiquettes. Les options proposées dépendent du type de graphique.
- **Bibliothèque**, dans le tableur, permet de retrouver les graphiques enregistrés du document. Le menu **…** de chaque carte propose ses actions de placement et d’export.

Dans le menu **…** d’une carte du tableur, **Exporter en JSON** conserve les valeurs et le style du graphique à cet instant. Pour les relire dans un autre document, ouvre son **Tableur → Bibliothèque → Importer un graphique JSON**. Pour transférer le graphique avec ses cellules modifiables, utilise la sauvegarde complète du document.
