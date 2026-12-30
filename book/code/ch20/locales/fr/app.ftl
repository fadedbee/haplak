# The app's messages, in French. Every key starts "app-".

app-name = Kettle & Crumb
app-served-by = Servi par { $node }
app-nav-home = Accueil
app-nav-products = Boutique
app-nav-basket = Panier
app-nav-search = Rechercher
app-nav-about = Qui sommes-nous
app-signed-in = Connecté en tant que { $name }
app-account = Votre compte
app-logout = Se déconnecter
app-nav-orders = Vos commandes
app-nav-stock = Stock
app-nav-recent-orders = Commandes
app-nav-export = Exporter
app-nav-users = Utilisateurs
app-nav-add-people = Ajouter des personnes
app-login = Se connecter
app-register = S’inscrire
app-unavailable = La boutique est injoignable pour le moment. Réessayez dans un instant.
app-language = Langue
app-language-change = Changer
app-lang-en-GB = English (UK)
app-lang-en-US = English (US)
app-lang-fr = Français

## The home page

app-home-title = Accueil
app-home-heading = Bienvenue chez Kettle & Crumb
app-home-text =
    Théières, bouilloires et livres de pâtisserie, chez une petite boutique
    qui aime les trois.
app-home-browse = Voir tout ce que nous vendons

# ANCHOR: brewing
app-brewing-heading = Comment l’infuser
app-brewing-help = Choisissez un thé, et nous vous dirons comment l’infuser.
app-tea-black = Noir
app-tea-green = Vert
app-tea-white = Blanc
app-tea-oolong = Oolong
app-tea-herbal = Tisane
app-tea-pu-erh = Pu-erh
app-tea-jasmine = Jasmin
app-tea-rooibos = Rooibos
app-brew = Thé { $tea } : infusez-le à { $celsius } °C pendant { $minutes ->
    [one] une minute
   *[other] { $minutes } minutes
}.
# ANCHOR_END: brewing

## The about page

app-about-title = Qui sommes-nous
app-about-heading = À propos de Kettle & Crumb
app-about-text =
    Nous vendons ce dont nous nous servons dans notre propre cuisine : des
    théières qui versent sans goutter, des bouilloires qui durent, et les
    livres qui nous ont appris à faire de la pâtisserie.
app-about-back = Retour à la boutique

## The products

app-products-title = Boutique
app-products-heading = Tout ce que nous vendons
# ANCHOR: stock
app-in-stock = { $count ->
    [0] Épuisé
    [one] Un en stock
   *[other] { $count } en stock
}
# ANCHOR_END: stock
app-product-back = Retour à tout ce que nous vendons
app-no-such-product = Nous ne vendons pas cela, ou plus.
app-stock-title = Stock
app-stock-heading = Stock
app-stock-help =
    Tous les produits, les moins nombreux d’abord. Ceux qui manquent sont
    signalés : il est temps d’en commander.
app-stock-total = { $total } dans la boutique, { $held ->
    [0] dont aucun dans un panier
    [one] dont un dans un panier
   *[other] dont { $held } dans des paniers
}.
app-stock-less = Un de moins
app-stock-more = Un de plus
app-stock-sold = { $count ->
    [one] { $count } vendu
   *[other] { $count } vendus
}
app-product-discontinued = N'est plus vendu
app-stock-discontinue = Retirer de la vente
app-stock-discontinued = Retiré de la vente
app-stock-bring-back = Remettre en vente
app-takings-heading = Recettes
app-takings-none = Aucune commande cette semaine.
app-discontinue-has-stock = { $count ->
    [one] Il en reste un, en rayon ou dans un panier : seul un produit épuisé peut être retiré de la vente.
   *[other] Il en reste { $count }, en rayon ou dans des paniers : seul un produit épuisé peut être retiré de la vente.
}
app-stock-bring-back-first = Il est retiré de la vente : remettez-le en vente avant d'ajouter du stock.
app-stock-below-none = Il n’en reste aucun à retirer.
app-stock-held =
    Les autres sont dans des paniers : ils ne peuvent pas être retirés tant
    qu’ils n’ont pas été achetés ou reposés.
app-not-changed =
    Impossible de faire ce changement pour le moment : la boutique ne joint
    pas assez de ses serveurs. Réessayez dans un instant.

## The product form (for the shop's staff)

app-products-add = Ajouter un produit
app-product-edit = Modifier ce produit
app-form-new-title = Nouveau produit
app-form-edit-title = Modifier un produit
app-form-new-heading = Un nouveau produit
app-form-edit-heading = Modifier ce produit
app-form-code = Code (sur l’étiquette du produit)
app-form-name = Nom
app-form-price = Prix, £
app-form-stock = En stock
app-form-description = Description
app-form-save = Enregistrer
app-form-code-bad = Utilisez de 3 à 40 lettres minuscules, chiffres et tirets.
app-form-code-taken = Un autre produit a déjà ce code.
app-form-name-missing = Donnez un nom au produit.
app-form-name-long = Le nom ne doit pas dépasser 80 caractères.
app-form-price-bad = Donnez le prix en livres, par exemple 24 ou 24,50.
app-form-price-zero = Un produit ne peut pas être gratuit.
app-form-stock-bad = Donnez un nombre entier, 0 ou plus.

## Baskets

app-basket-add = En mettre un dans le panier
app-sold-out = Désolés : quelqu’un vient de prendre le dernier.
app-form-expired =
    Cette page était ouverte depuis trop longtemps, et rien n’a été
    changé. Réessayez.
app-basket-title = Votre panier
app-basket-heading = Votre panier
app-basket-empty = Votre panier est vide.
app-basket-remove = En retirer un
app-basket-line = { $quantity } × { $name }, à { $price } l’unité
app-basket-total = Total : { $total }
app-basket-held =
    Nous vous les réservons : personne d’autre ne peut les prendre tant
    qu’ils sont dans votre panier.
app-admins-only = Seuls les administrateurs de la boutique peuvent voir cette page.

## Checking out

app-basket-checkout = Passer la commande
app-checkout-title = Commande
app-checkout-heading = Passer la commande
app-checkout-email = Adresse e-mail, pour votre confirmation
app-checkout-card = Numéro de carte
app-checkout-expiry = Expiration (MM/AA)
app-checkout-expiry-example = MM/AA
app-checkout-place = Commander et payer { $total }
app-checkout-test-cards =
    Cette boutique vérifie les cartes sans les débiter : 4242 4242 4242 4242
    est acceptée, et 4000 0000 0000 0002 refusée.
app-checkout-email-bad = Donnez une adresse e-mail, par exemple anne@example.com.
app-checkout-card-bad = Ce n’est pas un numéro de carte : vérifiez les chiffres.
app-checkout-expiry-bad = Donnez le mois et l’année, par exemple 09/29.
app-checkout-declined = La carte a été refusée : essayez-en une autre.
app-checkout-changed =
    Votre panier a changé depuis l’affichage de cette page (un prix,
    peut-être) : vérifiez-le, puis commandez de nouveau.
app-checkout-unknown =
    Nous n’avons pas pu confirmer votre commande à temps. Regardez vos
    commandes dans une minute avant de réessayer : elle est peut-être passée.

## Orders

app-orders-title = Vos commandes
app-orders-heading = Vos commandes
app-orders-none = Vous n’avez encore rien commandé.
app-order-title = Votre commande
app-order-heading = Merci pour votre commande
app-order-number = Commande n° { $id }, passée le { $at }
app-order-total = Total : { $total }, payé par carte ({ $payment })
app-no-such-order = Cette commande n’existe pas.
app-recent-orders-title = Commandes récentes
app-recent-orders-heading = Commandes récentes
app-recent-orders-help =
    Les plus récentes d’abord. Les nouvelles apparaissent dès qu’elles sont
    passées.

## The confirmation email

app-mail-order-subject = Votre commande chez { $shop }
app-mail-order-hello = Bonjour { $name },
app-mail-order-body = Merci pour votre commande n° { $number }. Vous avez acheté :
app-mail-order-total = Total : { $total }
app-mail-order-end = Nous vous l’enverrons bientôt.

## The daily low-stock report

app-report-subject = Stock bas chez { $shop }
app-report-line = { $name } : { $count ->
    [0] plus aucun
    [one] plus qu’un
   *[other] plus que { $count }
}

## Finding things

app-products-more = En voir plus
app-quick-view = Aperçu rapide
app-search-title = Rechercher
app-search-heading = Rechercher dans la boutique
app-search-label = Mots à chercher
app-search-example = théière, pain…
app-search-none = Rien de ce que nous vendons ne correspond.
app-search-found = { $count ->
    [one] Un produit correspond.
   *[other] { $count } produits correspondent.
}

## Pictures

app-product-picture = Changer sa photo
app-picture-title = La photo d’un produit
app-picture-heading = Sa photo
app-picture-help =
    Une photo PNG, JPEG ou WebP, de 5 Mo au plus. Choisissez-la, puis
    enregistrez-la.
app-picture-save = Enregistrer la photo
app-picture-saved = La photo est enregistrée, sur chaque nœud.
app-picture-not-one = Ce fichier n’est pas une photo PNG, JPEG ou WebP.

## Delivery, and forgetting a customer

app-checkout-deliver-to = Livrer à
app-checkout-name = Nom
app-checkout-street = Rue
app-checkout-town = Ville
app-checkout-postcode = Code postal
app-checkout-missing = Remplissez ce champ, s’il vous plaît.
app-checkout-too-long = 100 caractères au plus.
app-order-delivery = Livrée à
app-order-no-address = (Aucune adresse n’est gardée pour cette commande.)
app-forget-link = M’oublier : supprimer mon compte et mes données personnelles
app-forget-title = M’oublier
app-forget-heading = M’oublier
app-forget-what =
    Quand vous nous demandez de vous oublier, nous supprimons, sur tous nos
    serveurs à la fois :
app-forget-email = votre adresse e-mail ;
app-forget-addresses = les adresses de livraison de vos commandes ;
app-forget-account = votre compte, si bien que vous ne pourrez plus vous connecter ;
app-forget-orders = les e-mails que nous vous avons envoyés, et votre nom sur vos commandes.
app-forget-kept =
    Nous gardons le contenu et le prix de chaque commande, sans votre nom :
    la loi demande à une boutique de tenir ses comptes.
app-forget-confirm = Tapez votre nom d’utilisateur pour confirmer
app-forget-button = M’oublier
app-forget-confirm-wrong = Ce n’est pas votre nom d’utilisateur.
app-forget-admin =
    Un administrateur ne peut pas être oublié : demandez d’abord à un autre
    administrateur de vous retirer ce rôle.
