# Les messages de haplak : la page d'état et celles des données. Chaque clé commence par « haplak- ».

haplak-status-title = État
haplak-status-heading = La grappe, vue par le nœud { $node }
haplak-status-help = Ce que voit ce nœud, mis à jour chaque seconde. Chaque nœud a sa propre vue : juste après une panne, un autre peut voir la grappe autrement.
haplak-status-serving-all = { $nodes ->
    [one] En service : ce nœud est le seul, et il est à jour.
   *[other] En service : les { $nodes } nœuds fonctionnent, et celui-ci est à jour.
}
haplak-status-serving-some = En service : { $functioning } des { $nodes } nœuds fonctionnent, assez pour un quorum, et celui-ci est à jour.
haplak-status-no-quorum = Hors service : trop peu de nœuds fonctionnent pour décider quoi que ce soit.
haplak-status-catching-up = Pas encore en service : il rattrape les changements faits pendant son absence.
haplak-status-stopped = Hors service : il ne suit plus les changements de la grappe. Son journal dit pourquoi.
haplak-status-leader = Meneur : nœud { $node }.
haplak-status-applied = { $applied } changements appliqués sur les { $known } qu'il connaît.
haplak-status-log = Le journal garde les changements à partir de { $base } : { $size } sur disque, compacté { $compactions ->
    [one] une fois
   *[other] { $compactions } fois
} depuis le démarrage.
haplak-status-clock-near = Son horloge est à moins de { $ms } ms de celle de la grappe.
haplak-status-clock-ahead = Son horloge avance de { $seconds } s sur celle de la grappe.
haplak-status-clock-behind = Son horloge retarde de { $seconds } s sur celle de la grappe.
haplak-status-clock-unknown = Son horloge n'est pas encore comparée à celles de la plupart des nœuds.
haplak-status-clock-out = Son horloge est décalée de plus d'une minute : il ne propose rien tant qu'elle n'est pas remise à l'heure.
haplak-status-digests-agree = Sa base de données concorde avec celles des autres nœuds.
haplak-status-digests-disagree = Après le changement { $slots }, la base d'un autre nœud diffère de celle-ci.
haplak-status-digests-outvoted = Après le changement { $slots }, la base de ce nœud diffère de celles de la plupart des autres : il s'est arrêté. Supprimez son fichier de base de données, puis redémarrez-le pour la reconstruire.
haplak-status-blobs = { $count ->
    [one] Un blob gardé
   *[other] { $count } blobs gardés
} à côté du journal : { $size }.
haplak-status-up-for = En marche depuis { $minutes ->
    [one] une minute
   *[other] { $minutes } minutes
} ; démarré { $starts ->
    [one] une fois
   *[other] { $starts } fois
}.
haplak-status-nodes = Nœuds
haplak-status-this = ce nœud
haplak-status-up = en marche
haplak-status-down = sans nouvelles
haplak-status-leader-tag = meneur
haplak-status-heard = nouvelles il y a { $seconds } s
haplak-status-rtt-us = aller-retour { $us } µs
haplak-status-rtt-ms = aller-retour { $ms } ms
haplak-status-rtt-lowest-us = minimum { $us } µs
haplak-status-rtt-lowest-ms = minimum { $ms } ms
haplak-status-cluster = Grappe { $cluster }, de { $nodes ->
    [one] un nœud
   *[other] { $nodes } nœuds
}.
haplak-status-quorum = { $functioning } nœuds sur { $nodes } fonctionnent (le quorum est de { $quorum }).
haplak-status-connections = { $n ->
    [0] Aucune page en direct n'est ouverte sur ce nœud.
    [one] Une page en direct est ouverte sur ce nœud.
   *[other] { $n } pages en direct sont ouvertes sur ce nœud.
}
haplak-status-dropped = { $n ->
    [0] Aucun gros message aux autres nœuds n'a été abandonné.
    [one] Un gros message à un autre nœud a été abandonné : sa file était pleine.
   *[other] { $n } gros messages aux autres nœuds ont été abandonnés : leurs files étaient pleines.
}
haplak-status-certificate = Certificat pour { $names } : { $days ->
    [0] expire aujourd'hui.
    [one] expire dans un jour.
   *[other] expire dans { $days } jours.
}
haplak-status-certificate-expired = Certificat pour { $names } : expiré.
haplak-status-certificate-none = Pas encore de certificat pour { $names } : il est en cours de commande.
haplak-status-deadlines = Échéances en échec
haplak-status-deadlines-help = Ce que ce nœud a essayé de faire, et essaiera encore, une seconde plus tard, puis deux, et ainsi de suite jusqu'à une heure. D'autres nœuds essaient peut-être aussi.
haplak-status-deadline = { $field } de la ligne { $key } : { $attempts ->
    [one] un échec
   *[other] { $attempts } échecs
 } ; le dernier message : « { $error } ».
haplak-status-deadlines-more = { $n ->
    [one] Et une autre.
   *[other] Et { $n } autres.
 }
haplak-status-forbidden = Seuls les administrateurs peuvent voir l'état de la grappe.
haplak-size-bytes = { $n } octets
haplak-size-kb = { $n } Ko
haplak-size-mb = { $n } Mo
haplak-size-gb = { $n } Go

# Les pages des données. Les noms des modèles et des champs sont ceux du code.
haplak-data-title = Données
haplak-data-help = Toutes les tables, telles que ce nœud les a. Ces pages ne font que lire.
haplak-data-table = Table
haplak-data-rows = Lignes
haplak-data-unknown = (absente de cette version de l'application)
haplak-data-view = (une vue de { $model })
haplak-data-all-tables = Toutes les tables
haplak-data-back = Toute la table { $model }
haplak-data-count = { $count ->
    [0] Aucune ligne.
    [one] Une ligne.
   *[other] { $count } lignes.
}
haplak-data-by = Chercher par
haplak-data-key = la clé primaire
haplak-data-range = De et à
haplak-data-range-help = Une clé (7), ou un intervalle : 7..10 s'arrête avant 10, 7..=10 le comprend, 7.. n'a pas de fin. Un index sur plusieurs champs les prend séparés par des virgules, et peut s'arrêter avant le dernier. Mettez entre guillemets droits une clé contenant des espaces ou des points.
haplak-data-from = Dans l'ordre
haplak-data-last = de la dernière à la première
haplak-data-first = de la première à la dernière
haplak-data-find = Chercher
haplak-data-none = Aucune ligne.
haplak-data-more = En voir plus
haplak-data-referring = Lignes qui peuvent y faire référence
haplak-data-hidden = (masqué)
haplak-data-secret = (secret)
haplak-data-no-table = Il n'y a pas de table { $model }.
haplak-data-no-row = Il n'y a pas de ligne { $key }.
haplak-data-problem = Impossible de l'afficher : { $error }.
haplak-data-forbidden = Seuls les administrateurs peuvent voir les données.
haplak-data-sums = Sommes
haplak-data-sum = Somme
haplak-data-sum-group = Groupe
haplak-data-sum-total = Total
haplak-data-sum-withheld = Non affichée : { $why }.
haplak-data-sum-no-groups = Aucun groupe pour l’instant.
haplak-data-sum-more = (seuls les { $shown } premiers groupes sont affichés)

# Les refus de la base de données qu'une action d'un utilisateur peut causer (haplak_db::Error::message).
haplak-db-foreign-key-violation = Cela fait référence à un élément { $model } qui n'existe plus.
haplak-db-referenced = Impossible de le supprimer : { $count ->
    [one] un élément { $model } y fait référence
   *[other] { $count } éléments { $model } y font référence
}.
haplak-db-below-sum = Il n'y en a pas assez : { $short ->
    [one] il en manque un
   *[other] il en manque { $short }
}.
