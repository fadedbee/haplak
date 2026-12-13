# Les messages de haplak : la page d'état. Chaque clé commence par « haplak- ».

haplak-status-title = État
haplak-status-heading = La grappe, vue par le nœud { $node }
haplak-status-help = Ce que voit ce nœud, mis à jour chaque seconde. Chaque nœud a sa propre vue : juste après une panne, un autre peut voir la grappe autrement.
haplak-status-serving = En service : la plupart des nœuds fonctionnent, et celui-ci est à jour.
haplak-status-no-quorum = Hors service : trop peu de nœuds fonctionnent pour décider quoi que ce soit.
haplak-status-catching-up = Pas encore en service : il rattrape les changements faits pendant son absence.
haplak-status-leader = Meneur : nœud { $node }.
haplak-status-applied = { $applied } changements appliqués sur les { $known } qu'il connaît.
haplak-status-log = Le journal garde les changements à partir de { $base } : { $size } sur disque, compacté { $compactions ->
    [one] une fois
   *[other] { $compactions } fois
} depuis le démarrage.
haplak-status-clock-offset = Son horloge est à { $ms } ms de celle de la grappe.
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
haplak-status-forbidden = Seuls les administrateurs peuvent voir l'état de la grappe.
haplak-size-bytes = { $n } octets
haplak-size-kb = { $n } Ko
haplak-size-mb = { $n } Mo
haplak-size-gb = { $n } Go

# Les refus de la base de données qu'une action d'un utilisateur peut causer (haplak_db::Error::message).
haplak-db-foreign-key-violation = Cela fait référence à un élément { $model } qui n'existe plus.
haplak-db-referenced = Impossible de le supprimer : { $count ->
    [one] un élément { $model } y fait référence
   *[other] { $count } éléments { $model } y font référence
}.
