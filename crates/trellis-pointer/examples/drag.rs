//! Moves a window towards a corner of the screen, then resizes it from the top left, and
//! prints where it is after each step.

#![allow(clippy::print_stdout, reason = "an example that prints")]

use trellis_pointer::{Edges, Move, Resize, SizeLimits, snap_to_area};
use trellis_proto::Rect;

fn main() {
    let screen = Rect {
        x: 0,
        y: 0,
        width: 1280,
        height: 720,
    };
    let mut window = Rect {
        x: 200,
        y: 150,
        width: 640,
        height: 400,
    };

    let drag = Move::new(window, (300.0, 200.0));
    for pointer in [(250.0, 150.0), (150.0, 80.0), (105.0, 55.0)] {
        window = snap_to_area(drag.at(pointer), screen, 10);
        println!("move, pointer {pointer:?}: {window:?}");
    }

    let grabbed = (window.x.into(), window.y.into());
    let edges = Edges::nearest(window, grabbed.0, grabbed.1);
    let limits = SizeLimits::new((320, 200), (0, 0));
    let resize = Resize::new(window, edges, grabbed, limits);
    for pointer in [(100.0, 50.0), (300.0, 150.0), (900.0, 600.0)] {
        println!(
            "resize {edges:?}, pointer {pointer:?}: {:?}",
            resize.at(pointer)
        );
    }
}
