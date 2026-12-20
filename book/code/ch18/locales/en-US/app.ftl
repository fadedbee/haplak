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
app-discontinue-in-baskets = { $count ->
    [one] A cart still holds one: it can be discontinued once that's bought or put back.
   *[other] { $count } carts still hold one: it can be discontinued once they're bought or put back.
}
app-checkout-changed =
    Your cart has changed since this page showed it (a price, perhaps):
    check it, and place the order again.
app-takings-heading = Sales
