# The app's messages. Every key starts "app-".

# ANCHOR: name
app-name = Kettle & Crumb
# ANCHOR_END: name
app-served-by = Served by { $node }
app-nav-home = Home
app-nav-products = Shop
app-nav-basket = Basket
app-nav-search = Search
app-nav-about = About us
# ANCHOR: users
app-signed-in = Logged in as { $name }
app-account = Your account
app-logout = Log out
app-nav-orders = Your orders
app-nav-stock = Stock
app-nav-recent-orders = Orders
app-nav-export = Export
app-nav-users = Users
app-nav-add-people = Add people
app-login = Log in
app-register = Register
# ANCHOR_END: users
app-unavailable = The shop can't be reached just now. Try again in a moment.
# ANCHOR: languages
app-language = Language
app-language-change = Change
app-lang-en-GB = English (UK)
app-lang-en-US = English (US)
app-lang-fr = Français
# ANCHOR_END: languages

## The home page

app-home-title = Home
app-home-heading = Welcome to Kettle & Crumb
app-home-text =
    Teapots, kettles and books on baking, from a small shop that loves
    all three.
app-home-browse = See everything we sell

# ANCHOR: brewing
app-brewing-heading = How to brew it
app-brewing-help = Choose a tea, and we'll tell you how to brew it.
app-tea-black = Black
app-tea-green = Green
app-tea-white = White
app-tea-oolong = Oolong
app-tea-herbal = Herbal
app-tea-pu-erh = Pu-erh
app-tea-jasmine = Jasmine
app-tea-rooibos = Rooibos
app-brew = { $tea } tea: brew it at { $celsius } °C for { $minutes ->
    [one] one minute
   *[other] { $minutes } minutes
}.
# ANCHOR_END: brewing

## The about page

app-about-title = About us
app-about-heading = About Kettle & Crumb
app-about-text =
    We sell the things we use in our own kitchen: teapots that pour
    without dripping, kettles that last, and the books that taught us
    to bake.
app-about-back = Back to the shop

## The products

app-products-title = Shop
app-products-heading = Everything we sell
# ANCHOR: stock
app-in-stock = { $count ->
    [0] Out of stock
    [one] One in stock
   *[other] { $count } in stock
}
# ANCHOR_END: stock
app-product-back = Back to everything we sell
app-no-such-product = We don't sell that, or no longer do.
app-stock-title = Stock
app-stock-heading = Stock
app-stock-help =
    Every product, the fewest in the shop first. Those running low are
    marked: time to order more.
app-stock-less = One fewer
app-stock-more = One more
app-stock-sold = { $count } sold
app-stock-total = { $total } in the shop, { $held ->
    [0] none of them in baskets
    [one] one of them in a basket
   *[other] { $held } of them in baskets
}.
app-product-discontinued = No longer sold
app-stock-discontinue = Discontinue
app-stock-discontinued = Discontinued
app-stock-bring-back = Bring back
app-takings-heading = Takings
app-takings-none = No orders in the last week.
app-discontinue-has-stock = { $count ->
    [one] The shop still has one, on the shelf or in a basket: only a product with none left can be discontinued.
   *[other] The shop still has { $count }, on the shelf or in baskets: only a product with none left can be discontinued.
}
app-stock-bring-back-first = It's discontinued: bring it back before adding stock.
# ANCHOR: problems
app-stock-below-none = There are none left to take away.
app-stock-held =
    Baskets hold the rest: none can be taken away until they're bought or
    put back.
app-not-changed =
    That couldn't be changed just now: the shop can't reach enough of its
    servers. Try again in a moment.
# ANCHOR_END: problems

## The product form (for the shop's staff)

app-products-add = Add a product
app-product-edit = Change this product
app-form-new-title = New product
app-form-edit-title = Change a product
app-form-new-heading = A new product
app-form-edit-heading = Change this product
app-form-code = Code (on the product's label)
app-form-name = Name
app-form-price = Price, £
app-form-stock = In stock
app-form-description = Description
app-form-save = Save
# ANCHOR: problems
app-form-code-bad = Use 3 to 40 lower-case letters, digits and hyphens.
app-form-code-taken = Another product has this code.
app-form-name-missing = Give the product a name.
app-form-name-long = Keep the name to 80 characters.
app-form-price-bad = Give the price in pounds, such as 24 or 24.50.
app-form-price-zero = A product can't be free.
app-form-stock-bad = Give a whole number, 0 or more.
# ANCHOR_END: problems

## Baskets

app-basket-add = Put one in the basket
app-sold-out = Sorry: someone else has just taken the last one.
app-form-expired =
    That page had been open too long, so nothing was changed. Try again.
app-basket-title = Your basket
app-basket-heading = Your basket
app-basket-empty = Your basket is empty.
app-basket-remove = Put one back
app-basket-line = { $quantity } × { $name }, at { $price } each
app-basket-total = Total: { $total }
app-basket-held =
    We're keeping these for you: nobody else can take them while they're in
    your basket.
app-admins-only = Only the shop's admins may see that page.

## Checking out

app-basket-checkout = Check out
app-checkout-title = Check out
app-checkout-heading = Check out
app-checkout-email = Email address, for your confirmation
app-checkout-card = Card number
app-checkout-expiry = Expiry (MM/YY)
app-checkout-expiry-example = MM/YY
app-checkout-place = Place the order and pay { $total }
app-checkout-test-cards =
    This shop checks cards without charging them: 4242 4242 4242 4242
    is approved, and 4000 0000 0000 0002 declined.
# ANCHOR: problems
app-checkout-email-bad = Give an email address, such as ann@example.com.
app-checkout-card-bad = That isn't a card number: check its digits.
app-checkout-expiry-bad = Give the month and year, such as 09/29.
app-checkout-declined = The card was declined: try another.
app-checkout-changed =
    Your basket has changed since this page showed it (a price, perhaps):
    check it, and place the order again.
app-checkout-unknown =
    We couldn't confirm your order in time. Look at your orders in a
    minute before trying again: it may have gone through.
# ANCHOR_END: problems

## Orders

app-orders-title = Your orders
app-orders-heading = Your orders
app-orders-none = You haven't ordered anything yet.
app-order-title = Your order
app-order-heading = Thank you for your order
app-order-number = Order #{ $id }, placed { $at }
app-order-total = Total: { $total }, paid by card ({ $payment })
app-no-such-order = There's no such order.
app-recent-orders-title = Recent orders
app-recent-orders-heading = Recent orders
app-recent-orders-help = The newest first. More appear as they're placed.

## The confirmation email

app-mail-order-subject = Your order from { $shop }
app-mail-order-hello = Hello { $name },
app-mail-order-body = Thank you for your order, #{ $number }. You bought:
app-mail-order-total = Total: { $total }
app-mail-order-end = We'll send it to you soon.

## The daily low-stock report

app-report-subject = Low stock at { $shop }
app-report-line = { $name }: { $count ->
    [0] none left
    [one] one left
   *[other] { $count } left
}

## Finding things

app-products-more = Show more
app-quick-view = Quick look
app-search-title = Search
app-search-heading = Search the shop
app-search-label = Words to look for
app-search-example = teapot, bread…
app-search-none = Nothing we sell matches that.
app-search-found = { $count ->
    [one] One product matches.
   *[other] { $count } products match.
}

## Pictures

app-product-picture = Change its picture
app-picture-title = A product's picture
app-picture-heading = Its picture
app-picture-help =
    A PNG, JPEG or WebP picture, up to 5 MB. Choose one, then save it.
app-picture-save = Save the picture
app-picture-saved = The picture is saved, on every node.
app-picture-not-one = That file isn't a PNG, JPEG or WebP picture.

## Delivery, and forgetting a customer

app-checkout-deliver-to = Deliver to
app-checkout-name = Name
app-checkout-street = Street
app-checkout-town = Town
app-checkout-postcode = Postcode
app-checkout-missing = Fill this in, please.
app-checkout-too-long = Keep this to 100 characters.
app-order-delivery = Delivered to
app-order-no-address = (No address is kept for this order.)
app-forget-link = Forget me: delete my account and personal data
app-forget-title = Forget me
app-forget-heading = Forget me
app-forget-what = When you ask us to forget you, we delete, on every server at once:
app-forget-email = your email address;
app-forget-addresses = the addresses your orders went to;
app-forget-account = your account, so you can't log in again;
app-forget-orders = the emails we've sent you, and your name on your orders.
app-forget-kept =
    We keep what each order was, and what it cost, without your name: the law
    asks a shop to keep its accounts.
app-forget-confirm = Type your username to confirm
app-forget-button = Forget me
app-forget-confirm-wrong = That isn't your username.
app-forget-admin =
    An admin can't be forgotten: ask another admin to take away your admin
    rights first.
