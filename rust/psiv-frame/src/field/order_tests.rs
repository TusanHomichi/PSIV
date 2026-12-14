//! Focused behavioral tests and independent discriminating controls for
//! ordinary non-scene field sprite overlap ordering (`psiv-godot` `Field` tree:
//! `y_sort_enabled = true`, `z_index = 5`, feet-Y origin `rect.y + rect.height`,
//! and child creation/rebuild tie order).

use std::cmp::Ordering;
use std::collections::BTreeMap;

use psiv_core::palette::PALETTE_WORDS;
use psiv_core::{CharId, GameState, RetailLocation, RetailSave};
use psiv_data::color::cram_rgb;
use psiv_data::{GameData, PackOverlay};
use psiv_pack::png;
use psiv_runtime::{Pad, RuntimeEvent, Session};
use serde_json::{Value, json};

use super::{
    FieldObject, FieldSprite, FieldSpriteOrder, SpriteStrips, Strip, StripPicture, compare_sprites,
    compose, compose_ordered, feet_y, field_layer, field_sprites,
};
use crate::animation::FieldAnimation;
use crate::frame::{Coverage, HEIGHT, Layer, Rect, WIDTH};
use crate::indexed::Indexed;
use crate::map::MapPictures;
use crate::sprites::frame_top_left;

fn words() -> [u16; PALETTE_WORDS] {
    std::array::from_fn(|slot| ((slot as u16 & 7) << 1) | (((slot as u16 >> 3) & 7) << 5))
}

fn colour(slot: usize) -> [u8; 3] {
    cram_rgb(words()[slot])
}

fn picture(width: usize, height: usize, index: impl Fn(usize, usize) -> u8) -> Indexed {
    let mut pixels = Vec::with_capacity(width * height);
    for y in 0..height {
        for x in 0..width {
            pixels.push(index(x, y));
        }
    }
    Indexed {
        width,
        height,
        opaque: pixels.iter().map(|&index| index != 0).collect(),
        index: pixels,
        palette: (0..64u8).map(|index| [index, 1, 2]).collect(),
    }
}

/// Lit base of slot 1 everywhere and priority overlay of slot 17 on rows 40..48.
fn pictures(width: usize) -> MapPictures {
    MapPictures::from_pictures(
        picture(width, HEIGHT, |_, _| 1),
        Some(picture(width, HEIGHT, |_, y| {
            if (40..48).contains(&y) { 17 } else { 0 }
        })),
        true,
    )
}

/// Builds a two-frame strip of size `(w, h)` on `line`:
/// - frame 0: opaque `index0` on left half (`0..w/2`), transparent `0` on right half;
/// - frame 1: opaque `index1` across all `w` columns.
fn make_strip(w: usize, h: usize, line: Option<u8>, index0: u8, index1: u8) -> Strip {
    let half = w / 2;
    Strip {
        picture: StripPicture::Indexed(picture(w * 2, h, |x, _| {
            if x < half {
                index0
            } else if x >= w {
                index1
            } else {
                0
            }
        })),
        line,
        frame_count: 2,
        frame: (w as i32, h as i32),
    }
}

fn strips_from(entries: &[(&str, Strip)]) -> SpriteStrips {
    SpriteStrips {
        strips: entries
            .iter()
            .map(|(id, strip)| ((*id).to_owned(), strip.clone()))
            .collect::<BTreeMap<_, _>>(),
    }
}

fn sprite_rect(object: FieldObject, sheet: &str, frame: Option<i32>, rect: Rect) -> FieldSprite {
    FieldSprite {
        object,
        sheet: sheet.to_owned(),
        frame,
        rect,
    }
}

fn render(
    sprites: &[FieldSprite],
    strips: &SpriteStrips,
    order: Option<&FieldSpriteOrder>,
) -> Layer {
    compose_ordered(
        &pictures(WIDTH),
        (0, 0),
        &words(),
        true,
        sprites,
        strips,
        order,
    )
    .expect("synthetic field sprites compose")
}

/// Feet-Y (`rect.y + rect.height`, matching `SpriteStrip::node_position`) is the
/// primary sort key — NOT `rect.y` and NOT raw `anchor.y` alone.
///
/// Independent discriminating controls:
/// 1. A taller sprite whose top edge is *higher* (`rect.y` smaller) still draws
///    in front when its `feet_y` is larger.
/// 2. Two sprites placed via `frame_top_left(origin, anchor)` where the one with
///    a smaller `anchor.y` has a larger `anchor.y - origin_y + frame_height`
///    orders in front by `feet_y`, not raw `anchor.y`.
/// 3. Shifting the back sprite 1 px south past the front sprite's `feet_y` flips
///    the overlapping pixel colour.
/// 4. Input slice permutation (`[a, b]` vs `[b, a]`) produces identical output.
#[test]
fn feet_y_origin_orders_overlaps_rather_than_top_y_or_raw_anchor_y() {
    let strips = strips_from(&[
        ("tall", make_strip(8, 24, Some(2), 5, 6)),
        ("short", make_strip(8, 16, Some(3), 7, 8)),
    ]);

    // Control 1: tall has smaller top-Y (80 < 84) but larger feet-Y (104 > 100).
    let tall = sprite_rect(
        FieldObject::Object(0),
        "tall",
        Some(1),
        Rect::new(100, 80, 8, 24),
    );
    let short = sprite_rect(
        FieldObject::Object(1),
        "short",
        Some(1),
        Rect::new(100, 84, 8, 16),
    );
    assert_eq!(feet_y(tall.rect), 104);
    assert_eq!(feet_y(short.rect), 100);
    assert_eq!(compare_sprites(&short, &tall, None), Some(Ordering::Less));

    let ab = render(&[tall.clone(), short.clone()], &strips, None);
    let ba = render(&[short.clone(), tall.clone()], &strips, None);
    assert_eq!(ab, ba, "composition is independent of input slice order");
    ab.covered(Rect::new(100, 80, 8, 24))
        .expect("overlap covered");
    // Line 2 index 6 = slot 38 (tall) beats line 3 index 8 = slot 56 (short).
    assert_eq!(ab.pixel(104, 90), Some(colour(32 + 6)));

    // Control 2: anchor.y = 100 with origin_y = 16, height = 24 -> feet_y = 108;
    // anchor.y = 104 with origin_y = 16, height = 16 -> feet_y = 104.
    let (ax, ay) = frame_top_left((4, 16), (120, 100));
    let (bx, by) = frame_top_left((4, 16), (120, 104));
    let a = sprite_rect(
        FieldObject::Leader,
        "tall",
        Some(1),
        Rect::new(ax, ay, 8, 24),
    );
    let b = sprite_rect(
        FieldObject::Object(0),
        "short",
        Some(1),
        Rect::new(bx, by, 8, 16),
    );
    assert_eq!(feet_y(a.rect), 108);
    assert_eq!(feet_y(b.rect), 104);
    let by_anchor = render(&[a, b], &strips, None);
    assert_eq!(by_anchor.pixel(120, 96), Some(colour(32 + 6)));

    // Control 3: move short 5 px south (feet_y 100 -> 105 > 104) to flip winner.
    let mut short_south = short;
    short_south.rect.y += 5;
    assert_eq!(feet_y(short_south.rect), 105);
    let flipped = render(&[tall, short_south], &strips, None);
    assert_eq!(flipped.pixel(104, 96), Some(colour(48 + 8)));
}

/// Equal feet-Y ties that are invariant across every creation/rebuild history
/// of `psiv-godot`'s `Field` tree resolve even on snapshot-only draws (`order = None`):
/// - `Follower(1) < Follower(2) < Follower(3) < Leader`
/// - `Vehicle < Object(0) < Object(2)`
///
/// Discriminating controls:
/// - Input slice permutations produce identical layers.
/// - Moving the tie-loser 1 px south (`feet_y + 1`) flips the overlap winner.
#[test]
fn history_invariant_equal_feet_y_ties_resolve_and_yield_to_one_pixel_feet_y_shift() {
    let strips = strips_from(&[
        ("a", make_strip(8, 16, Some(2), 5, 5)),
        ("b", make_strip(8, 16, Some(2), 6, 6)),
        ("c", make_strip(8, 16, Some(3), 7, 7)),
    ]);
    let same = Rect::new(100, 100, 8, 16);
    let one_south = Rect::new(100, 101, 8, 16);

    // Follower(1) < Follower(2) < Leader on equal feet_y.
    let f1 = sprite_rect(FieldObject::Follower(1), "a", Some(1), same);
    let f2 = sprite_rect(FieldObject::Follower(2), "b", Some(1), same);
    let leader = sprite_rect(FieldObject::Leader, "c", Some(1), same);
    let party_ab = render(&[f1.clone(), f2.clone(), leader.clone()], &strips, None);
    let party_ba = render(&[leader.clone(), f2.clone(), f1.clone()], &strips, None);
    assert_eq!(party_ab, party_ba);
    assert_eq!(
        party_ab.pixel(102, 108),
        Some(colour(48 + 7)),
        "Leader wins tie"
    );
    // Without Leader, Follower(2) beats Follower(1).
    let followers = render(&[f2.clone(), f1.clone()], &strips, None);
    assert_eq!(
        followers.pixel(102, 108),
        Some(colour(32 + 6)),
        "Follower(2) beats Follower(1)"
    );
    // Control: Follower(1) 1 px south beats Leader.
    let f1_south = sprite_rect(FieldObject::Follower(1), "a", Some(1), one_south);
    let flipped_party = render(&[f1_south, leader], &strips, None);
    assert_eq!(flipped_party.pixel(102, 108), Some(colour(32 + 5)));

    // Vehicle < Object(0) < Object(2) on equal feet_y.
    let veh = sprite_rect(FieldObject::Vehicle, "a", Some(1), same);
    let npc0 = sprite_rect(FieldObject::Object(0), "b", Some(1), same);
    let npc2 = sprite_rect(FieldObject::Object(2), "c", Some(1), same);
    let veh_npcs = render(&[npc2.clone(), veh.clone(), npc0.clone()], &strips, None);
    assert_eq!(
        veh_npcs.pixel(102, 108),
        Some(colour(48 + 7)),
        "Object(2) wins tie"
    );
    let veh_npc0 = render(&[npc0.clone(), veh.clone()], &strips, None);
    assert_eq!(
        veh_npc0.pixel(102, 108),
        Some(colour(32 + 6)),
        "Object(0) beats Vehicle"
    );
    // Control: Vehicle 1 px south beats Object(0).
    let veh_south = sprite_rect(FieldObject::Vehicle, "a", Some(1), one_south);
    let flipped_veh = render(&[veh_south, npc0], &strips, None);
    assert_eq!(flipped_veh.pixel(102, 108), Some(colour(32 + 5)));
}

/// History-dependent equal-feet-Y ties (`Leader`/`Follower` vs `Object`) follow
/// the exact `psiv-godot` tree lifecycle when `FieldSpriteOrder` is observed,
/// and remain uncovered when `order = None`.
///
/// Discriminating controls:
/// 1. Snapshot (`order = None`): `Leader` vs `Object(0)` and `Follower(1)` vs
///    `Object(0)` leave overlapping opaque pixels uncovered, while a third
///    sprite 1 px south covers those pixels and one 1 px north leaves them uncovered.
/// 2. Solo boot (`rebuild_npcs` -> `sync_followers(1)`): `Leader < Object(0)`.
/// 3. 2-member boot (`rebuild_npcs` -> `sync_followers(2)`): `Object(0) < Follower(1) < Leader`.
/// 4. Map rebuild without pool growth (`rebuild_npcs` -> `sync_followers(2)`):
///    flips to `Follower(1) < Leader < Object(0)`.
/// 5. 3rd member joins mid-map (`sync_followers(3)`): splits followers around
///    NPCs: `Follower(1) < Object(0) < Follower(2) < Leader`.
/// 6. Shrinking and regrowing within the existing pool high-water mark does NOT
///    move `Leader` back behind or ahead of rebuilt NPCs.
#[test]
fn party_npc_equal_feet_y_ties_follow_godot_tree_lifecycle_and_stay_ambiguous_on_snapshots() {
    let strips = strips_from(&[
        ("leader", make_strip(8, 16, Some(2), 5, 5)),
        ("f1", make_strip(8, 16, Some(2), 6, 6)),
        ("f2", make_strip(8, 16, Some(2), 9, 9)),
        ("npc", make_strip(8, 16, Some(3), 7, 7)),
        ("other", make_strip(8, 16, Some(3), 8, 8)),
    ]);
    let same = Rect::new(100, 100, 8, 16);
    let leader = sprite_rect(FieldObject::Leader, "leader", Some(1), same);
    let f1 = sprite_rect(FieldObject::Follower(1), "f1", Some(1), same);
    let f2 = sprite_rect(FieldObject::Follower(2), "f2", Some(1), same);
    let npc = sprite_rect(FieldObject::Object(0), "npc", Some(1), same);

    // Control 1: snapshot (`order = None`) keeps ambiguous ties uncovered.
    let snap_leader_npc = render(&[leader.clone(), npc.clone()], &strips, None);
    assert_eq!(
        snap_leader_npc.covered(Rect::new(100, 100, 1, 1)),
        Err(Coverage::Uncovered { x: 100, y: 100 })
    );
    let snap_f1_npc = render(&[f1.clone(), npc.clone()], &strips, None);
    assert!(snap_f1_npc.covered(Rect::new(100, 100, 1, 1)).is_err());

    // Third sprite 1 px south covers the ambiguous pair below it; 1 px north does not.
    let south = sprite_rect(
        FieldObject::Object(1),
        "other",
        Some(1),
        Rect::new(100, 101, 8, 16),
    );
    let north = sprite_rect(
        FieldObject::Object(1),
        "other",
        Some(1),
        Rect::new(100, 99, 8, 16),
    );
    let covered_by_south = render(&[leader.clone(), npc.clone(), south], &strips, None);
    assert_eq!(covered_by_south.pixel(102, 108), Some(colour(48 + 8)));
    assert!(
        covered_by_south.covered(Rect::new(102, 100, 1, 1)).is_err(),
        "row above south sprite stays ambiguous"
    );
    let north_behind = render(&[leader.clone(), npc.clone(), north], &strips, None);
    assert!(north_behind.covered(Rect::new(102, 108, 1, 1)).is_err());
    assert_eq!(
        north_behind.pixel(102, 99),
        Some(colour(48 + 8)),
        "row reached only by north sprite draws"
    );

    // Control 2: solo boot -> Leader < Object(0) -> Object(0) wins.
    let mut solo = FieldSpriteOrder::default();
    solo.rebuild_npcs();
    solo.sync_followers(1);
    assert_eq!(
        solo.compare_tie(FieldObject::Leader, FieldObject::Object(0)),
        Some(Ordering::Less)
    );
    let solo_layer = render(&[leader.clone(), npc.clone()], &strips, Some(&solo));
    assert_eq!(solo_layer.pixel(102, 108), Some(colour(48 + 7)));

    // Control 3: 2-member boot -> Object(0) < Follower(1) < Leader.
    let mut tree = FieldSpriteOrder::default();
    tree.rebuild_npcs();
    tree.sync_followers(2);
    assert_eq!(
        tree.compare_tie(FieldObject::Object(0), FieldObject::Follower(1)),
        Some(Ordering::Less)
    );
    assert_eq!(
        tree.compare_tie(FieldObject::Follower(1), FieldObject::Leader),
        Some(Ordering::Less)
    );
    assert_eq!(
        render(&[leader.clone(), npc.clone()], &strips, Some(&tree)).pixel(102, 108),
        Some(colour(32 + 5)),
        "Leader beats Object(0) after initial follower growth"
    );
    assert_eq!(
        render(&[f1.clone(), npc.clone()], &strips, Some(&tree)).pixel(102, 108),
        Some(colour(32 + 6)),
        "Follower(1) beats Object(0) after initial follower growth"
    );

    // Control 4: doorway / map rebuild with unchanged 2-member party flips
    // both Leader and Follower(1) behind rebuilt Object(0).
    tree.rebuild_npcs();
    tree.sync_followers(2);
    assert_eq!(
        render(&[leader.clone(), npc.clone()], &strips, Some(&tree)).pixel(102, 108),
        Some(colour(48 + 7)),
        "rebuilt Object(0) moves in front of Leader"
    );
    assert_eq!(
        render(&[f1.clone(), npc.clone()], &strips, Some(&tree)).pixel(102, 108),
        Some(colour(48 + 7)),
        "rebuilt Object(0) moves in front of Follower(1)"
    );

    // Control 5: 3rd member joins mid-map -> Follower(1) < Object(0) < Follower(2) < Leader.
    tree.sync_followers(3);
    assert_eq!(
        render(&[f1.clone(), npc.clone()], &strips, Some(&tree)).pixel(102, 108),
        Some(colour(48 + 7)),
        "existing Follower(1) stays behind Object(0)"
    );
    assert_eq!(
        render(&[f2.clone(), npc.clone()], &strips, Some(&tree)).pixel(102, 108),
        Some(colour(32 + 9)),
        "newly created Follower(2) lands in front of Object(0)"
    );
    assert_eq!(
        render(&[leader.clone(), npc.clone()], &strips, Some(&tree)).pixel(102, 108),
        Some(colour(32 + 5)),
        "move_child(&party, -1) puts Leader back in front of Object(0)"
    );

    // Control 6: shrinking to 1 and regrowing to 3 after a rebuild does NOT
    // reallocate already-pooled followers or move Leader past rebuilt NPCs.
    tree.sync_followers(1);
    tree.rebuild_npcs();
    tree.sync_followers(3);
    assert_eq!(
        render(&[leader, npc.clone()], &strips, Some(&tree)).pixel(102, 108),
        Some(colour(48 + 7))
    );
    assert_eq!(
        render(&[f2, npc], &strips, Some(&tree)).pixel(102, 108),
        Some(colour(48 + 7))
    );
}

/// Preserves transparency (PNG alpha and live CRAM colour 0), priority overlay,
/// withheld sprite uncertainty, past-picture-edge uncertainty, facing/frame
/// neutrality, and duplicate-object safety.
#[test]
fn preserves_transparency_priority_withheld_edge_facing_and_duplicate_ambiguity() {
    let mut colour0_opaque = make_strip(8, 16, Some(2), 5, 6);
    let StripPicture::Indexed(picture) = &mut colour0_opaque.picture else {
        panic!("expected indexed strip");
    };
    picture.opaque.fill(true);
    let strips = strips_from(&[
        ("front_half", colour0_opaque),
        ("back_full", make_strip(8, 16, Some(3), 7, 8)),
    ]);

    // Front sprite (feet_y 54 > back feet_y 50) uses frame 0: left 4 cols opaque
    // (index 5), right 4 cols index 0 (transparent on live CRAM line even when
    // PNG opaque bit is set). Priority overlay covers rows 40..48.
    let front = sprite_rect(
        FieldObject::Leader,
        "front_half",
        Some(0),
        Rect::new(100, 38, 8, 16),
    );
    let back = sprite_rect(
        FieldObject::Object(0),
        "back_full",
        Some(1),
        Rect::new(100, 34, 8, 16),
    );
    let layer = render(&[front.clone(), back.clone()], &strips, None);
    layer
        .covered(Rect::new(100, 34, 8, 20))
        .expect("all covered");
    // Above overlay (row 39): left half = front (slot 37), right half = back (slot 56).
    assert_eq!(layer.pixel(101, 39), Some(colour(32 + 5)));
    assert_eq!(layer.pixel(105, 39), Some(colour(48 + 8)));
    // Inside priority overlay (rows 40..48): overlay (slot 17) beats both sprites.
    assert_eq!(layer.pixel(101, 44), Some(colour(17)));
    assert_eq!(layer.pixel(105, 44), Some(colour(17)));
    // Below overlay (row 49): left half = front, right half = back (colour 0 transparent).
    assert_eq!(layer.pixel(101, 49), Some(colour(32 + 5)));
    assert_eq!(layer.pixel(105, 49), Some(colour(48 + 8)));

    // Facing / frame change: switching front from frame 0 to frame 1 (same rect,
    // same feet_y) changes only pixel occupancy, never order.
    let mut front_turned = front.clone();
    front_turned.frame = Some(1);
    let turned = render(&[front_turned, back], &strips, None);
    assert_eq!(turned.pixel(105, 49), Some(colour(32 + 6)));

    // Ambiguous equal-feet-Y pair: transparent column of one sprite does NOT
    // poison an opaque pixel of the other, and priority overlay covers the tie.
    let tied_a = sprite_rect(
        FieldObject::Leader,
        "front_half",
        Some(0),
        Rect::new(100, 36, 8, 16),
    );
    let tied_b = sprite_rect(
        FieldObject::Object(0),
        "back_full",
        Some(1),
        Rect::new(100, 36, 8, 16),
    );
    let tied = render(&[tied_a, tied_b], &strips, None);
    assert!(
        tied.covered(Rect::new(101, 38, 1, 1)).is_err(),
        "opaque overlap uncovered"
    );
    assert_eq!(
        tied.pixel(105, 38),
        Some(colour(48 + 8)),
        "transparent front pixel does not make back pixel ambiguous"
    );
    assert_eq!(
        tied.pixel(101, 44),
        Some(colour(17)),
        "priority overlay covers ambiguous overlap"
    );

    // Withheld sprite uncovers its whole rectangle below the overlay even when
    // behind a drawn sprite (unknown pixels preserved).
    let withheld_behind = sprite_rect(
        FieldObject::Object(0),
        "back_full",
        None,
        Rect::new(100, 34, 8, 16),
    );
    let with_unknown = render(&[front, withheld_behind], &strips, None);
    assert!(with_unknown.covered(Rect::new(101, 39, 1, 1)).is_err());
    assert_eq!(with_unknown.pixel(101, 44), Some(colour(17)));
    assert_eq!(
        with_unknown.pixel(101, 51),
        Some(colour(32 + 5)),
        "drawn pixel outside withheld rect stays covered"
    );

    // Past base picture edge: overlapping known opaque sprites remain uncovered.
    let narrow = compose(
        &pictures(104),
        (0, 0),
        &words(),
        true,
        &[
            sprite_rect(
                FieldObject::Leader,
                "front_half",
                Some(1),
                Rect::new(100, 60, 8, 16),
            ),
            sprite_rect(
                FieldObject::Object(0),
                "back_full",
                Some(1),
                Rect::new(100, 64, 8, 16),
            ),
        ],
        &strips,
    )
    .unwrap();
    assert_eq!(narrow.pixel(103, 68), Some(colour(48 + 8)));
    assert!(narrow.covered(Rect::new(104, 68, 1, 1)).is_err());

    // Duplicate FieldObject at equal feet_y stays uncovered even with observed order.
    let mut observed = FieldSpriteOrder::default();
    observed.rebuild_npcs();
    observed.sync_followers(2);
    let dup = render(
        &[
            sprite_rect(
                FieldObject::Object(0),
                "front_half",
                Some(1),
                Rect::new(100, 100, 8, 16),
            ),
            sprite_rect(
                FieldObject::Object(0),
                "back_full",
                Some(1),
                Rect::new(100, 100, 8, 16),
            ),
        ],
        &strips,
        Some(&observed),
    );
    assert!(dup.covered(Rect::new(102, 108, 1, 1)).is_err());
}

/// End-to-end session + `FieldAnimation` test on an editable copy of the
/// committed MIT sandbox pack: verifies real `field_layer` and
/// `AnimatedField::field_layer` overlap resolution across save-load party
/// stacking, `Leader` vs `Object(0)` tie ambiguity on snapshots, observed
/// initial boot vs `MapRefreshed` tie flip, and 1-cell south feet-Y dominance.
#[test]
fn sandbox_session_and_animation_resolve_real_overlaps_and_rebuild_flips() {
    let scratch = psiv_testkit::scratch_dir("field-sprite-order-sandbox");
    psiv_testkit::editable_copy(&psiv_testkit::sandbox_pack(), scratch.path());
    let pack = scratch.path();

    // Solid 128x24 (8 frames of 16x24) distinct-colour strips for Leader, Follower(1), Guide.
    let solid = |rgb: [u8; 3]| {
        png::encode_indexed(128, 24, &[1u8; 128 * 24], &[[0, 0, 0], rgb], &[0])
            .expect("solid strip encodes")
    };
    let leader_rgb = [210, 40, 40];
    let follower_rgb = [40, 210, 40];
    let guide_rgb = [40, 40, 210];
    std::fs::write(pack.join("sprites/hero.png"), solid(leader_rgb)).unwrap();
    std::fs::write(pack.join("sprites/scout.png"), solid(follower_rgb)).unwrap();
    std::fs::write(pack.join("sprites/guide.png"), solid(guide_rgb)).unwrap();

    // Add a second party sheet pointing at sprites/scout.png.
    let party_path = pack.join("sprites/party.json");
    let mut party: Value = serde_json::from_slice(&std::fs::read(&party_path).unwrap()).unwrap();
    let mut scout = party["sheets"][0].clone();
    scout["id"] = json!("Scout");
    scout["png"] = json!("sprites/scout.png");
    party["sheets"].as_array_mut().unwrap().push(scout);
    party["sheet_count"] = json!(2);
    std::fs::write(&party_path, serde_json::to_vec_pretty(&party).unwrap()).unwrap();

    let boot_at = |cell_x: u16, cell_y: u16| -> Session {
        let data = GameData::load(pack).expect("scratch sandbox loads");
        let mut game = GameState::new();
        game.set_party([Some(CharId(0)), Some(CharId(1)), None, None, None]);
        Session::start(data)
            .from_save(RetailSave {
                snapshot: game.snapshot(),
                location: RetailLocation {
                    world_index: 0,
                    map_index_2: 0x010,
                    map_index: 0x010,
                    char_x: cell_x * 16,
                    char_y: cell_y * 16,
                },
            })
            .expect("two-member save boots")
    };

    let overlay = PackOverlay::base(pack);

    // 1. Stacked on save load away from NPCs at (10, 7): Leader beats Follower(1)
    //    even on a snapshot draw (under camp, where party frames are clock-free).
    let mut stacked = boot_at(10, 7);
    assert!(stacked.open_camp_menu());
    stacked.frame(Pad::NEUTRAL);
    let sprites = field_sprites(&stacked).expect("sprites place");
    let leader = sprites
        .iter()
        .find(|s| s.object == FieldObject::Leader)
        .unwrap();
    let follower = sprites
        .iter()
        .find(|s| s.object == FieldObject::Follower(1))
        .unwrap();
    assert_eq!(
        leader.rect, follower.rect,
        "save load stacks party on one cell"
    );
    let snap = field_layer(&stacked, &overlay).expect("snapshot draws");
    snap.covered(leader.rect)
        .expect("Leader vs Follower(1) tie is history-invariant");
    assert_eq!(
        snap.pixel((leader.rect.x + 8) as usize, (leader.rect.y + 12) as usize),
        Some(leader_rgb)
    );

    // 2. Stacked on Guide 0's exact cell (8, 5): equal feet_y for Leader,
    //    Follower(1) and Object(0).
    let mut on_guide = boot_at(8, 5);
    assert!(on_guide.open_camp_menu());
    on_guide.frame(Pad::NEUTRAL);
    let sprites = field_sprites(&on_guide).expect("sprites place");
    let guide = sprites
        .iter()
        .find(|s| s.object == FieldObject::Object(0))
        .unwrap();
    let leader = sprites
        .iter()
        .find(|s| s.object == FieldObject::Leader)
        .unwrap();
    assert_eq!(leader.rect, guide.rect);

    // Snapshot without tree history leaves Leader vs Object(0) tie uncovered.
    let snap_tie = field_layer(&on_guide, &overlay).expect("snapshot draws");
    assert!(snap_tie.covered(guide.rect).is_err());

    // Observed initial boot: rebuild_npcs then sync_followers(2) -> Leader wins.
    let mut animation = FieldAnimation::default();
    let boot_layer = animation
        .enter_field(&on_guide)
        .field_layer(&overlay)
        .expect("observed boot draws");
    boot_layer
        .covered(guide.rect)
        .expect("boot order resolves tie");
    assert_eq!(
        boot_layer.pixel((guide.rect.x + 8) as usize, (guide.rect.y + 12) as usize),
        Some(leader_rgb)
    );

    // After MapRefreshed: NPCs rebuild at end without follower pool growth -> Guide 0 wins.
    assert!(animation.event(on_guide.runtime(), &RuntimeEvent::MapRefreshed));
    let rebuilt_layer = animation
        .sample(&on_guide, None)
        .field_layer(&overlay)
        .expect("rebuilt field draws");
    rebuilt_layer
        .covered(guide.rect)
        .expect("post-rebuild order resolves tie");
    assert_eq!(
        rebuilt_layer.pixel((guide.rect.x + 8) as usize, (guide.rect.y + 12) as usize),
        Some(guide_rgb)
    );

    // 3. One cell south of Guide 0 at (8, 6): feet_y 80 > 64 beats even post-rebuild
    //    NPC tie priority across the 8 px vertical overlap (rows 56..64).
    let south = boot_at(8, 6);
    let mut south_anim = FieldAnimation::default();
    south_anim.enter_field(&south);
    assert!(south_anim.event(south.runtime(), &RuntimeEvent::MapRefreshed));
    let south_draw = south_anim.sample(&south, None);
    let south_sprites = south_draw.field_sprites().unwrap();
    let south_leader = south_sprites
        .iter()
        .find(|s| s.object == FieldObject::Leader)
        .unwrap();
    let south_guide = south_sprites
        .iter()
        .find(|s| s.object == FieldObject::Object(0))
        .unwrap();
    assert_eq!(south_leader.rect.y, south_guide.rect.y + 16);
    let south_layer = south_draw.field_layer(&overlay).unwrap();
    south_layer
        .covered(Rect::new(south_guide.rect.x, south_guide.rect.y, 16, 40))
        .expect("overlapping band is covered");
    // Top 16 rows: Guide 0 only.
    assert_eq!(
        south_layer.pixel(
            (south_guide.rect.x + 8) as usize,
            (south_guide.rect.y + 8) as usize
        ),
        Some(guide_rgb)
    );
    // Middle 8 overlapping rows: Leader wins by feet-Y despite MapRefreshed.
    assert_eq!(
        south_layer.pixel(
            (south_guide.rect.x + 8) as usize,
            (south_leader.rect.y + 4) as usize
        ),
        Some(leader_rgb)
    );
    // Bottom 16 rows: Leader beats stacked Follower(1).
    assert_eq!(
        south_layer.pixel(
            (south_leader.rect.x + 8) as usize,
            (south_leader.rect.y + 16) as usize
        ),
        Some(leader_rgb)
    );
}

/// `$124` moving platforms ride at `z_index = 4`, strictly behind all ordinary
/// actors (`z_index = 5`) regardless of feet-Y, while equal-tier ties follow
/// observed reused `temporary_nodes` history and stay uncovered when unproven.
#[test]
fn plank_z_tiers_and_reused_temporary_node_history_order_overlaps_conservatively() {
    let strips = strips_from(&[
        ("plank", make_strip(8, 16, Some(3), 7, 7)),
        ("actor", make_strip(8, 16, Some(2), 5, 5)),
        ("other", make_strip(8, 16, Some(2), 6, 6)),
    ]);

    // 1. Plank (z_index = 4) draws strictly behind Leader (z_index = 5) even when
    //    the plank's feet-Y is further south than Leader's.
    let plank_south = sprite_rect(
        FieldObject::TemporaryPlatform(1),
        "plank",
        Some(1),
        Rect::new(100, 104, 8, 16),
    );
    let leader_north = sprite_rect(
        FieldObject::Leader,
        "actor",
        Some(1),
        Rect::new(100, 100, 8, 16),
    );
    assert_eq!(
        compare_sprites(&plank_south, &leader_north, None),
        Some(Ordering::Less)
    );
    let ab = render(&[plank_south.clone(), leader_north.clone()], &strips, None);
    let ba = render(&[leader_north, plank_south], &strips, None);
    assert_eq!(ab, ba);
    ab.covered(Rect::new(100, 100, 8, 20))
        .expect("plank behind actor is covered");
    assert_eq!(ab.pixel(102, 108), Some(colour(32 + 5)));
    assert_eq!(ab.pixel(102, 118), Some(colour(48 + 7)));

    // 2. Two planks (both z_index = 4): distinct feet-Y resolves; equal feet-Y
    //    stays uncovered without reused-node history.
    let same = Rect::new(100, 100, 8, 16);
    let plank1 = sprite_rect(FieldObject::TemporaryPlatform(1), "plank", Some(1), same);
    let plank2 = sprite_rect(FieldObject::TemporaryPlatform(2), "other", Some(1), same);
    assert_eq!(compare_sprites(&plank1, &plank2, None), None);
    let tied_planks = render(&[plank1.clone(), plank2.clone()], &strips, None);
    assert!(tied_planks.covered(Rect::new(102, 108, 1, 1)).is_err());

    let plank2_south = sprite_rect(
        FieldObject::TemporaryPlatform(2),
        "other",
        Some(1),
        Rect::new(100, 102, 8, 16),
    );
    let sorted_planks = render(&[plank1.clone(), plank2_south], &strips, None);
    assert_eq!(sorted_planks.pixel(102, 108), Some(colour(32 + 6)));

    // 3. Reused `temporary_nodes` history: slot 5 allocated before `rebuild_npcs`
    //    stays behind rebuilt `Object(0)` and behind newly allocated slot 1,
    //    even across slot reuse and role switches (`Temporary` -> `RewrittenObject`).
    let mut order = FieldSpriteOrder::default();
    order.rebuild_npcs();
    order.ensure_temporary_node(5);
    order.rebuild_npcs();
    order.ensure_temporary_node(5); // reused: keeps pre-rebuild rank
    order.ensure_temporary_node(1); // new: lands after rebuilt NPCs

    assert_eq!(
        order.compare_tie(FieldObject::Temporary(5), FieldObject::Object(0)),
        Some(Ordering::Less)
    );
    assert_eq!(
        order.compare_tie(FieldObject::Object(0), FieldObject::Temporary(1)),
        Some(Ordering::Less)
    );
    assert_eq!(
        order.compare_tie(FieldObject::Temporary(5), FieldObject::Temporary(1)),
        Some(Ordering::Less)
    );
    assert_eq!(
        order.compare_tie(FieldObject::RewrittenObject(5), FieldObject::Temporary(1)),
        Some(Ordering::Less)
    );
    // Unrecorded slot 2 stays conservatively unproven (`None`), and two roles on
    // the same slot stay unproven (`None`).
    assert_eq!(
        order.compare_tie(FieldObject::Temporary(1), FieldObject::Temporary(2)),
        None
    );
    assert_eq!(
        order.compare_tie(FieldObject::Temporary(5), FieldObject::RewrittenObject(5)),
        None
    );

    let temp5 = sprite_rect(FieldObject::Temporary(5), "actor", Some(1), same);
    let npc0 = sprite_rect(FieldObject::Object(0), "plank", Some(1), same);
    let temp1 = sprite_rect(FieldObject::Temporary(1), "other", Some(1), same);
    let reused_vs_npc = render(&[temp5.clone(), npc0.clone()], &strips, Some(&order));
    assert_eq!(reused_vs_npc.pixel(102, 108), Some(colour(48 + 7)));
    let npc_vs_new = render(&[npc0, temp1.clone()], &strips, Some(&order));
    assert_eq!(npc_vs_new.pixel(102, 108), Some(colour(32 + 6)));
    let reused_vs_new = render(&[temp5, temp1], &strips, Some(&order));
    assert_eq!(reused_vs_new.pixel(102, 108), Some(colour(32 + 6)));

    // Equal-feet-Y planks also follow recorded reused-node history.
    order.ensure_temporary_node(2);
    assert_eq!(
        order.compare_tie(
            FieldObject::TemporaryPlatform(1),
            FieldObject::TemporaryPlatform(2)
        ),
        Some(Ordering::Less)
    );
    let ordered_planks = render(&[plank1, plank2], &strips, Some(&order));
    assert_eq!(ordered_planks.pixel(102, 108), Some(colour(32 + 6)));
}
