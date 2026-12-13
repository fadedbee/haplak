# haplak-test-app's messages. Every key starts "test-".

test-in-stock = { $count ->
    [one] One in stock
   *[other] { $count } in stock
}
test-product-text = The product is { $name }.
test-name-missing = Give the product a name.
