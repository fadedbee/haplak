# The app's messages. Every key starts "app-".

# ANCHOR: name
app-name = Kettle & Crumb
# ANCHOR_END: name
app-served-by = Served by node { $node }
app-nav-home = Home
app-nav-products = Shop
app-nav-about = About us
app-unavailable = The shop can't be reached just now. Try again in a moment.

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
app-stock-heading = Stock taking
app-stock-help =
    For the shop's staff: one more arrived, or one fewer is on the shelf.
    (Anyone can use these buttons until the shop has staff accounts.)
app-stock-less = One fewer
app-stock-more = One more
# ANCHOR: problems
app-stock-below-none = There are none left to take away.
app-not-changed =
    That couldn't be changed just now: the shop can't reach enough of its
    servers. Try again in a moment.
# ANCHOR_END: problems
