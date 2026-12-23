// `plot` above its declaration is still olang's module here
let native = plot
share fn kind() = typeof(native)
share fn plot(x) = x * 2
share fn hidden_use() = plot(4)
