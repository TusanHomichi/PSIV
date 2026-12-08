//! HEWN: all non-Zio carriers, each with no animation RNG.
//!
//! Phantom's $70C (loc_EB94,ps4.asm:21074; loc_2C6E2,58047) ends
//! in the five-slot loc_24BB6 (48562-48575).
//! ChaosSorcr's four carriers load $730 (loc_E926,20923;
//! loc_2B6F8,56987) and share CORRSION's five-slot loc_2C03A
//! (57574-57593). SaLews loads $798 (loc_E136,20414;
//! loc_299BE,54905) and ends in loc_24BB6.
//! Zio2 remains owned by the specialized Zio resolver.
use super::{DamageRoute, all_party};

pub(super) const ROUTES: &[DamageRoute] = &[
    all_party(108, 0x4F),
    all_party(111, 0x4F),
    all_party(112, 0x4F),
    all_party(113, 0x4F),
    all_party(138, 0x4F),
    all_party(121, 0x4F),
];
