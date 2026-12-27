# haplak's own messages: the status and data pages. Every key starts "haplak-".

haplak-status-title = Status
haplak-status-heading = The cluster, as node { $node } sees it
haplak-status-help = This node's view, brought up to date every second. Each node has its own: for a moment after a failure, another may see the cluster differently.
haplak-status-serving-all = { $nodes ->
    [one] Serving: this is the only node, and it has caught up.
   *[other] Serving: all { $nodes } nodes are up, and this one has caught up.
}
haplak-status-serving-some = Serving: { $functioning } of the { $nodes } nodes are up, enough for a quorum, and this one has caught up.
haplak-status-no-quorum = Not serving: too few nodes are up for anything to be decided.
haplak-status-catching-up = Not serving yet: catching up with changes made while it was away.
haplak-status-stopped = Not serving: it has stopped following the cluster's changes. Its log says why.
haplak-status-leader = Leader: node { $node }.
haplak-status-applied = Applied { $applied } of the { $known } changes it knows of.
haplak-status-log = The log holds the changes from { $base } on: { $size } on disk, compacted { $compactions ->
    [one] once
   *[other] { $compactions } times
} since it started.
haplak-status-clock-near = Its clock is within { $ms } ms of the cluster's.
haplak-status-clock-ahead = Its clock is { $seconds } s ahead of the cluster's.
haplak-status-clock-behind = Its clock is { $seconds } s behind the cluster's.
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
haplak-status-rtt-lowest-us = lowest { $us } µs
haplak-status-rtt-lowest-ms = lowest { $ms } ms
haplak-status-cluster = Cluster { $cluster }, of { $nodes ->
    [one] one node
   *[other] { $nodes } nodes
}.
haplak-status-quorum = { $functioning } of { $nodes } nodes functioning (a quorum is { $quorum }).
haplak-status-connections = { $n ->
    [0] No live pages are open on this node.
    [one] One live page is open on this node.
   *[other] { $n } live pages are open on this node.
}
haplak-status-dropped = { $n ->
    [0] No large messages to other nodes dropped.
    [one] One large message to another node dropped: its queue was full.
   *[other] { $n } large messages to other nodes dropped: their queues were full.
}
haplak-status-certificate = Certificate for { $names }: { $days ->
    [0] expires today.
    [one] expires in a day.
   *[other] expires in { $days } days.
}
haplak-status-certificate-expired = Certificate for { $names }: expired.
haplak-status-certificate-none = No certificate yet for { $names }: one is being ordered.
haplak-status-deadlines = Failing deadlines
haplak-status-deadlines-help = What this node has tried to do, and will try again, a second later, then two, and so on up to an hour. Other nodes may be trying too.
haplak-status-deadline = { $field } of row { $key }: failed { $attempts ->
    [one] once
   *[other] { $attempts } times
 }, and the last time said "{ $error }".
haplak-status-deadlines-more = { $n ->
    [one] And one more.
   *[other] And { $n } more.
 }
haplak-status-forbidden = Only admins may see the cluster's status.
haplak-size-bytes = { $n } bytes
haplak-size-kb = { $n } KB
haplak-size-mb = { $n } MB
haplak-size-gb = { $n } GB

# The data pages. A model's and a field's names are as the code has them.
haplak-data-title = Data
haplak-data-help = Every table, as this node has it. These pages only read.
haplak-data-table = Table
haplak-data-rows = Rows
haplak-data-unknown = (not in this version of the app)
haplak-data-view = (a view of { $model })
haplak-data-all-tables = All tables
haplak-data-back = All of { $model }
haplak-data-count = { $count ->
    [one] One row.
   *[other] { $count } rows.
}
haplak-data-by = Find by
haplak-data-key = the primary key
haplak-data-range = From and to
haplak-data-range-help = One key (7), or a range: 7..10 stops before 10, 7..=10 includes it, 7.. has no end. An index of several fields takes them with commas between, and may stop early. Put quotes around a key with spaces or dots in it.
haplak-data-from = In order
haplak-data-last = from the last to the first
haplak-data-first = from the first to the last
haplak-data-find = Find
haplak-data-none = No rows.
haplak-data-more = Show more
haplak-data-referring = Rows that may refer to it
haplak-data-hidden = (hidden)
haplak-data-secret = (secret)
haplak-data-no-table = There is no table { $model }.
haplak-data-no-row = There is no row { $key }.
haplak-data-problem = That can't be shown: { $error }.
haplak-data-forbidden = Only admins may look at the data.
haplak-data-sums = Sums
haplak-data-sum = Sum
haplak-data-sum-group = Group
haplak-data-sum-total = Total
haplak-data-sum-withheld = Not shown: { $why }.
haplak-data-sum-no-groups = No groups yet.
haplak-data-sum-more = (only the first { $shown } groups are shown)

# The database's refusals that a user's action can cause (haplak_db::Error::message).
haplak-db-foreign-key-violation = That refers to a { $model } that no longer exists.
haplak-db-referenced = It can't be deleted: { $count ->
    [one] a { $model } refers
   *[other] { $count } { $model } rows refer
} to it.
haplak-db-below-sum = There aren't enough: { $short ->
    [one] one more
   *[other] { $short } more
} would be needed.
