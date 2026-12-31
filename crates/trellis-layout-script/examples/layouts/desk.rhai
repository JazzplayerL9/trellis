// One large window in the middle, the others in rows on both sides.

fn info() {
    #{ name: "Desk: a large one in the middle", symbol: "|O|" }
}

fn arrange(ctx) {
    let first = ctx.tiles.extract(0, 1);
    let others = ctx.tiles.extract(1);
    if others.is_empty() {
        return [ctx.area];
    }
    let side = (1.0 - ctx.master_share) / 2.0;
    let left = ctx.area.left(side);
    let right = ctx.area.right(side);
    let middle = ctx.area.without_left(side).left(ctx.master_share / (1.0 - side));

    // Every other window goes to the left, the rest to the right.
    let on_left = [];
    let on_right = [];
    for (tile, at) in others {
        if at % 2 == 0 { on_right.push(tile); } else { on_left.push(tile); }
    }
    let left = left.rows(on_left);
    let right = right.rows(on_right);
    let places = [middle];
    for (tile, at) in others {
        places.push(if at % 2 == 0 { right[at / 2] } else { left[at / 2] });
    }
    places
}
