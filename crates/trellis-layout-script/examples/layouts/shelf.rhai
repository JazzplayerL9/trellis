// The first window on top, the others side by side on a shelf below it.

fn info() {
    #{ name: "Shelf: one above, a row below", symbol: "[_]", master: "top", shares: "columns" }
}

fn arrange(ctx) {
    let count = min(ctx.master_count, ctx.count);
    let above = ctx.tiles.extract(0, count);
    let below = ctx.tiles.extract(count);
    if above.is_empty() || below.is_empty() {
        return ctx.area.columns(ctx.tiles);
    }
    let places = ctx.area.top(ctx.master_share).columns(above);
    places + ctx.area.without_top(ctx.master_share).columns(below)
}
