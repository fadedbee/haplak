# haplak's own messages: the status page. Every key starts "haplak-".

haplak-status-title = Status
haplak-status-heading = The cluster, as node { $node } sees it
haplak-status-help = This node's view, brought up to date every second. Each node has its own: for a moment after a failure, another may see the cluster differently.
haplak-status-serving = Serving: most of the nodes are up, and this one has caught up.
haplak-status-no-quorum = Not serving: too few nodes are up for anything to be decided.
haplak-status-catching-up = Not serving yet: catching up with changes made while it was away.
haplak-status-leader = Leader: node { $node }.
haplak-status-applied = Applied { $applied } of the { $known } changes it knows of.
haplak-status-log = The log holds the changes from { $base } on: { $size } on disk, compacted { $compactions ->
    [one] once
   *[other] { $compactions } times
} since it started.
haplak-status-clock-offset = Its clock is { $ms } ms from the cluster's.
haplak-status-clock-unknown = Its clock isn't yet compared with most of the nodes'.
haplak-status-clock-out = Its clock is more than a minute out: it proposes nothing until it's set right.
haplak-status-digests-agree = Its database agrees with the other nodes'.
haplak-status-digests-disagree = After change { $slots }, another node's database differs from this one's.
haplak-status-digests-outvoted = After change { $slots }, this node's database differs from most of the others': it has stopped. Delete its database file, and start it again to rebuild it.
haplak-status-blobs = { $count ->
    [one] One blob
   *[other] { $count } blobs
} kept beside the log: { $size }.
haplak-status-up-for = Up for { $minutes ->
    [one] a minute
   *[other] { $minutes } minutes
}; started { $starts ->
    [one] once
   *[other] { $starts } times
}.
haplak-status-nodes = Nodes
haplak-status-this = this node
haplak-status-up = up
haplak-status-down = not heard from
haplak-status-leader-tag = leader
haplak-status-heard = heard from { $seconds } s ago
haplak-status-rtt-us = round trip { $us } µs
haplak-status-rtt-ms = round trip { $ms } ms
haplak-status-forbidden = Only admins may see the cluster's status.
haplak-size-bytes = { $n } bytes
haplak-size-kb = { $n } KB
haplak-size-mb = { $n } MB
haplak-size-gb = { $n } GB

# The database's refusals that a user's action can cause (haplak_db::Error::message).
haplak-db-foreign-key-violation = That refers to a { $model } that no longer exists.
haplak-db-referenced = It can't be deleted: { $count ->
    [one] a { $model } refers
   *[other] { $count } { $model } rows refer
} to it.
