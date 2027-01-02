// The first window beside the others, or above them: Super+Ctrl+T turns the two. Every workspace
// remembers how it stands and where the border is.

fn info() {
    #{ name: "Hinge: one window, turned with a key", symbol: "[/]", memory: true }
}

fn arrange(ctx) {
    if ctx.count == 1 {
        return [ctx.area];
    }
    let share = ctx.memory.share ?? 0.6;
    let others = ctx.tiles.extract(1);
    if ctx.memory.above ?? false {
        [ctx.area.top(share)] + ctx.area.without_top(share).columns(others)
    } else {
        [ctx.area.left(share)] + ctx.area.without_left(share).rows(others)
    }
}

// The keys of the tree layout arrive here as texts.
fn message(ctx, text) {
    if text == "turn" {
        ctx.memory.above = !(ctx.memory.above ?? false);
        return #{ memory: ctx.memory };
    }
    if text == "even" {
        ctx.memory.share = 0.5;
        return #{ memory: ctx.memory };
    }
    // Nothing: the window manager does what it does in every layout.
}

// The border is dragged, or moved with Super+Ctrl and an arrow.
fn resize(ctx, at, edges, dx, dy) {
    let above = ctx.memory.above ?? false;
    let by = if above { dy.to_float() / ctx.area.h } else { dx.to_float() / ctx.area.w };
    let share = (ctx.memory.share ?? 0.6) + by;
    let holds = if above {
        if at == 0 { edges.bottom } else { edges.top }
    } else {
        if at == 0 { edges.right } else { edges.left }
    };
    if holds && ctx.count > 1 {
        ctx.memory.share = max(0.1, min(0.9, share));
        return #{ memory: ctx.memory };
    }
}
