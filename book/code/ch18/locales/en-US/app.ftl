# The app's messages in American English: only those that differ from British
# English (locales/en-GB), which it borrows the rest from.

# ANCHOR: cart
app-nav-basket = Cart
app-basket-add = Add one to the cart
app-basket-title = Your cart
app-basket-heading = Your cart
app-basket-empty = Your cart is empty.
app-basket-held =
    We're keeping these for you: nobody else can take them while they're in
    your cart.
# ANCHOR_END: cart
app-stock-total = { $total } in the store, { $held ->
    [0] none of them in carts
    [one] one of them in a cart
   *[other] { $held } of them in carts
}.
app-discontinue-has-stock = { $count ->
    [one] The store still has one, on the shelf or in a cart: only a product with none left can be discontinued.
   *[other] The store still has { $count }, on the shelf or in carts: only a product with none left can be discontinued.
}
app-stock-held =
    Carts hold the rest: none can be taken away until they're bought or put
    back.
app-checkout-changed =
    Your cart has changed since this page showed it (a price, perhaps):
    check it, and place the order again.
app-takings-heading = Sales
