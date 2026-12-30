# Les messages propres à haplak-view.  Chaque clé commence par view-.

view-language-name = Français

view-money-gbp = { $sign }{ $amount } £

view-error-title = Erreur
view-error-bad-request = La requête est incompréhensible.
view-error-forbidden = Vous n'avez pas accès à cette page.
view-error-not-found = Cette page n'existe pas.
view-error-method = Cette action n'est pas possible sur cette page.
view-error-too-large = C'est trop volumineux pour être envoyé.
view-error-too-many = Trop de requêtes : veuillez patienter un instant, puis réessayer.
view-rate-limited = Trop de requêtes : réessayez dans { $secs ->
    [one] une seconde
   *[other] { $secs } secondes
}.
view-error-unavailable = Ce service est momentanément indisponible : veuillez réessayer bientôt.
view-error-server = Une erreur s'est produite. Elle a été signalée.
view-error-other = La requête n'a pas pu être traitée.
# On an error page: which node drew it (its name, as the app's own footer gives it).
view-served-by = Servi par { $node }

# Shown while a live page has lost its server and is trying to reach one again.
view-reconnecting = Reconnexion…
# Shown when a live page joins a node whose scripts or styles have changed since it was
# drawn, with a button to reload it.
view-updated = Cette page a été mise à jour.
view-reload = Recharger
# Shown while a live page's server can't save changes, and no other server can take the page.
view-limited = Les modifications ne peuvent pas être enregistrées pour le moment.
# Shown while something clicked or sent has had no answer for a second.
view-waiting = Tentative en cours…

view-upload-ready = prêt
view-upload-progress = { $percent }{"\u00A0"}%
view-upload-storing = enregistrement sur les autres nœuds
view-upload-stored = enregistré
view-upload-io = n’a pas pu être enregistré ({ $why })
view-upload-failed = échec ({ $why })
view-upload-too-many = trop de fichiers : { $max } au maximum
view-upload-too-large = trop volumineux : { $size } au maximum
view-upload-not-accepted = type non accepté ({ $types })

view-size-bytes = { $n ->
    [one] { $n } octet
   *[other] { $n } octets
}
view-size-kb = { $n } ko
view-size-mb = { $n } Mo
view-load-failed = Cette partie de la page n’a pas pu être chargée.
