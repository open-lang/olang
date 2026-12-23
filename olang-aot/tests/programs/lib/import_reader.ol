use fs { basename as take }
share fn read_name() = take("a/b.txt")
share use std.str { to_upper }
