//! Check complete windows at known Piata tape frames. The session opens the
//! named counters directly. We compare equivalent pages, without claiming
//! that the menu clocks or the result messages are synchronized.
use psiv_compare::{first_mismatch, region_rmse};
use psiv_data::{BattleFiles, GameData, PackOverlay};
use psiv_frame::camp::CampChrome;
use psiv_frame::surface::{Sheet, Surface};
use psiv_frame::window::rasterize;
use psiv_frame::{Layer, Rect};
use psiv_runtime::{Button, Pad, Session, ShopPage};
use std::sync::Arc;

#[path = "support/reference.rs"]
mod reference;
use reference::{pinned, region, rgb, verify};

const PURSE: Rect = Rect::new(16, 16, 104, 24);
const PORTRAIT: Rect = Rect::new(48, 56, 48, 48);
const CHOICES: Rect = Rect::new(40, 112, 64, 40);
const REST: Rect = Rect::new(48, 112, 56, 40);
const BUY: Rect = Rect::new(112, 48, 160, 24);
const SELL: Rect = Rect::new(144, 16, 112, 24);
const CONFIRM: Rect = Rect::new(56, 104, 56, 40);

const FRAMES: &str = "oracle/frames/shop-piata";
fn reference_frame(frame: u64) -> psiv_compare::Rgb {
    let (png, raw) = match frame {
        9429 => (
            "f1e66e4bddcc2cae36c03061a99fa034edb1d6ad02f57e3eeb08d4af34bca8c3",
            "a7963a23944be6eb9882019af33a26f8404f6cce9d867ab1cd8290b0a4152583",
        ),
        9581 => (
            "85c17eac0d21470faae62e9184e6f15cfe08a51f78d39f04b19782541d5b3ae5",
            "22e426fcbed5e30710e683dee5f7f4ced522fe3e7ee98b29d9b65d6ad58a5e76",
        ),
        10152 => (
            "f67c0f74c9fb08848069621b9187f315991424ad517b6ed80bd2d8f5a477400b",
            "0f354ee1172884667a1df7762e38047b0d8a642799dd23de0aa8b51b59c68abf",
        ),
        10309 => (
            "bbaba97155730193c91a27fedba745961cad46a9f2363d744097e47b4c6647bb",
            "84d8a389f70b7896db21e3707adf429b673dd5d7d2a20e6096dcbd4031a91a16",
        ),
        10405 => (
            "781ba95c2a8a0884cc623cd9ecc1eecfe3247a236e921f9a28fb04f3b5318dfe",
            "6d94b7f3621d44dc916716a7040d3f3c32d60de3fa432776bc423a2c51b72c5f",
        ),
        10777 => (
            "77a644303ccd95bde6857a596e0396871881f84cbe9859e6ea4dc916c2429ddd",
            "961d048cef91bfb649683e0f322c8036a93fa988fcf9d14c897a5714f696b57c",
        ),
        10901 => (
            "bccad85181423b078d3fe7a322daaf2070f897aeae84938c35fb9c64c87230c7",
            "7ca19a180140e21c93099dc55a263d0224173593701f6e8a137d922a403adbc9",
        ),
        11025 => (
            "1713f2c8ca721e652398f48c876da5baaa569648499aae92e5838c1c22698160",
            "a2122295e28ccd89f7455344a8c33a432960fb0d211a54d6a884dbfab5318fb6",
        ),
        11173 => (
            "015a850f3945a9e13c5623c3a0516d7d67c249d9314764c475df09f229cb9b74",
            "b5d7f694d61def0826bc14eb9a9ad6c3a0831ba2107daf15f0732476916ab2cd",
        ),
        _ => panic!("missing pins for frame {frame}"),
    };
    let path = format!("{FRAMES}/frame_{frame}.png");
    let bytes = pinned(&path, png).expect("the Piata capture set is incomplete");
    verify(&bytes, frame, raw)
}

struct Shop {
    session: Session,
    chrome: CampChrome,
    portrait: Arc<Sheet>,
}

impl Shop {
    fn open(mount: &PackOverlay, data: GameData, counter: usize) -> Self {
        let set = data.dialogue().unwrap();
        let chrome = CampChrome::new(
            &Sheet::read_indexed(mount, &set.window.png).unwrap(),
            Sheet::read_indexed(mount, "dialogue/menu_font.png").unwrap(),
            &set,
        )
        .unwrap();
        let mut session = Session::start(data)
            .with_battles(BattleFiles::load_overlay(mount).unwrap())
            .new_game()
            .unwrap();
        assert!(session.open_shop_counter(counter));
        session.frame(Pad::NEUTRAL);
        let view = session.shop_view().unwrap();
        assert_eq!(view.counter.id, counter);
        let path = view.counter.portrait_png.as_deref().unwrap();
        let portrait = Arc::new(Sheet::read_indexed(mount, path).unwrap());
        Self {
            session,
            chrome,
            portrait,
        }
    }

    fn press(&mut self, button: Button) {
        self.session.frame(Pad::new(button));
        self.session.frame(Pad::NEUTRAL);
    }

    fn draw(&self, change: impl FnOnce(&mut psiv_runtime::ShopView)) -> Layer {
        let mut view = self.session.shop_view().unwrap().clone();
        change(&mut view);
        let list = self.chrome.shop(&view, Some(&self.portrait));
        let mut surface = Surface::default();
        rasterize(&list, &mut surface).unwrap();
        surface.layer()
    }

    fn check(&self, page: ShopPage, frame: u64, more: &[Rect]) {
        assert_eq!(self.session.shop_view().unwrap().page, page);
        let expected = reference_frame(frame);
        let layer = self.draw(|_| {});
        let actual = rgb(&layer);
        for &rect in [PURSE, PORTRAIT].iter().chain(more) {
            layer.covered(rect).expect("opaque shop window");
            let r = region(rect);
            assert_eq!(
                first_mismatch(&actual, &expected, r).unwrap(),
                None,
                "{page:?} at {frame} {rect:?}"
            );
            assert_eq!(region_rmse(&actual, &expected, r).unwrap(), 0.0);
        }
        let changed = self.draw(|v| v.money += 1);
        assert!(
            first_mismatch(&rgb(&changed), &expected, region(PURSE))
                .unwrap()
                .is_some()
        );
        if more.contains(&CONFIRM) {
            let other = self.draw(|v| v.confirm_selection ^= 1);
            assert!(
                first_mismatch(&rgb(&other), &expected, region(CONFIRM))
                    .unwrap()
                    .is_some()
            );
        }
        assert_eq!(self.draw(|_| {}).rgb(), layer.rgb());
    }
}

#[test]
fn the_piata_shop_and_inn_windows_match_the_reference() {
    let Some(pack) = psiv_testkit::runtime_pack("manifest.json") else {
        eprintln!("no local pack, skipping Piata windows");
        return;
    };
    match std::fs::symlink_metadata(psiv_testkit::repo_root().join(FRAMES)) {
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            eprintln!("no Piata captures, skipping");
            return;
        }
        other => {
            other.expect("can check the Piata captures");
        }
    }
    let mount = PackOverlay::base(&pack);
    let data = GameData::load(&pack).unwrap();
    // Tape 26, inn at map $19.
    let mut inn = Shop::open(&mount, data.clone(), 0);
    inn.check(ShopPage::InnGreeting, 9429, &[]);
    inn.press(Button::Speak);
    inn.check(ShopPage::InnConfirm, 10152, &[REST]);

    // Tape 23, store at map $1B. Some first frames of marked steps
    // precede the corresponding windows, so use visible page boundaries.
    let mut shop = Shop::open(&mount, data, 12);
    shop.check(ShopPage::Greeting, 9581, &[CHOICES]);
    shop.press(Button::Speak);
    shop.press(Button::Speak);
    shop.check(ShopPage::BuyList, 10309, &[CHOICES, BUY]);
    shop.press(Button::Speak);
    shop.check(ShopPage::BuyConfirm, 10405, &[CHOICES, BUY, CONFIRM]);
    shop.press(Button::Speak);
    shop.press(Button::Speak);
    shop.check(ShopPage::Root, 10777, &[CHOICES]);
    shop.press(Button::Down);
    shop.check(ShopPage::Root, 10901, &[CHOICES]);
    shop.press(Button::Speak);
    shop.check(ShopPage::SellList, 11025, &[CHOICES, SELL]);
    shop.press(Button::Speak);
    shop.check(ShopPage::SellConfirm, 11173, &[CHOICES, SELL, CONFIRM]);
    eprintln!("all nine shop and inn window comparisons matched exactly");
}
