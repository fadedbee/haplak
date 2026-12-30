# haplak-view's own messages.  Every key starts view-.

# The locale's name in its own language, for language menus.
view-language-name = English (UK)

# An amount in pounds sterling: $sign is the minus sign or nothing, and
# $amount the number, formatted.
view-money-gbp = { $sign }£{ $amount }

view-error-title = Error
view-error-bad-request = The request couldn't be understood.
view-error-forbidden = You may not see this page.
view-error-not-found = There's no such page.
view-error-method = That can't be done to this page.
view-error-too-large = That's too large to send.
view-error-too-many = Too many requests: please wait a moment and try again.
view-rate-limited = Too many requests: try again in { $secs ->
    [one] a second
   *[other] { $secs } seconds
}.
view-error-unavailable = This is unavailable just now: please try again shortly.
view-error-server = Something went wrong. It has been reported.
view-error-other = The request couldn't be served.
# On an error page: which node drew it (its name, as the app's own footer gives it).
view-served-by = Served by { $node }

# Shown while a live page has lost its server and is trying to reach one again.
view-reconnecting = Reconnecting…
# Shown when a live page joins a node whose scripts or styles have changed since it was
# drawn, with a button to reload it.
view-updated = This page has been updated.
view-reload = Reload
# Shown while a live page's server can't save changes, and no other server can take the page.
view-limited = Changes can't be saved just now.
# Shown while something clicked or sent has had no answer for a second.
view-waiting = Still trying…

view-upload-ready = ready
view-upload-progress = { $percent }%
view-upload-storing = storing on other nodes
view-upload-stored = stored
view-upload-io = could not be stored ({ $why })
view-upload-failed = failed ({ $why })
view-upload-too-many = too many files: at most { $max }
view-upload-too-large = too large: at most { $size }
view-upload-not-accepted = not an accepted type ({ $types })

view-size-bytes = { $n ->
    [one] { $n } byte
   *[other] { $n } bytes
}
view-size-kb = { $n } kB
view-size-mb = { $n } MB
view-load-failed = This part of the page could not be loaded.
