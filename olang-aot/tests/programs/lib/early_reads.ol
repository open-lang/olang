fn add_one() = total + 1
share let before = attempt(add_one)
let total = 41
share fn after() = add_one()
