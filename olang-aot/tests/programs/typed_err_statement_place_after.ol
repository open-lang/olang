// A statement goes on after a block inside it has run: the division is
// the outer `let`'s, not the block's last statement's.
fn share_of(total, parts) = {
    let each = (if total > 0 => {
        let start = total
        start
    } else => { 0 }) / parts
    each
}
println(share_of(6, 2))
println(share_of(6, 0))
