//! ROM-free extractor checks retained from retired `test_gate_battle_attack` (#551).
//! Non-square sprites catch a row/column stride swap that square sprites miss.
use super::*;

#[test]
fn non_square_column_stride_both_flips_and_transparent_black_sat_ownership() {
    let canvas = Canvas {
        min_x: 0,
        min_y: 0,
        width: 16,
        height: 24,
    };
    let sprite = |tile: u8, width: u8, height: u8, flip, priority| {
        Json::object()
            .with("tile_index", tile)
            .with("width_tiles", width)
            .with("height_tiles", height)
            .with("h_flip", flip)
            .with("v_flip", flip)
            .with("x", 0u8)
            .with("y", 0u8)
            .with("priority", priority)
    };
    let tiles: Vec<_> = (1..=6).map(|i| [i; 64]).collect();
    for (flip, expected) in [(false, [1, 4, 2, 5, 3, 6]), (true, [6, 3, 5, 2, 4, 1])] {
        let record = Json::object().with("entries", vec![sprite(0, 2, 3, flip, false)]);
        let [p, ..] = render(&tiles, &record, canvas, (0, 0)).unwrap();
        assert_eq!([p[0], p[8], p[128], p[136], p[256], p[264]], expected);
    }
    let mut tiles = [[1; 64], [2; 64]];
    tiles[0][0] = 0;
    for first_priority in [false, true] {
        let record = Json::object().with(
            "entries",
            vec![
                sprite(0, 1, 1, false, first_priority),
                sprite(1, 1, 1, false, !first_priority),
            ],
        );
        let [combined, low, high] = render(
            &tiles,
            &record,
            Canvas {
                width: 8,
                height: 8,
                ..canvas
            },
            (0, 0),
        )
        .unwrap();
        assert_eq!(combined, [vec![2], vec![1; 63]].concat());
        let (front, rear) = if first_priority {
            (high, low)
        } else {
            (low, high)
        };
        assert_eq!(front, [vec![0], vec![1; 63]].concat());
        assert_eq!(rear, [vec![2], vec![0; 63]].concat());
        assert!(front.iter().zip(&rear).all(|(&a, &b)| a == 0 || b == 0));
        assert_eq!(
            front
                .iter()
                .zip(&rear)
                .map(|(a, b)| a | b)
                .collect::<Vec<_>>(),
            combined
        );
    }
}
