// The program's first argument is its file, as the build was given it
let args = os.args()
println(args)
println([fs.basename(args[0]), fs.dirname(args[0])])
