use re { replace as take }
share fn digits_out(s) = take("[0-9]+", s, "#")
share fn die() = random.randint(1, 1)
