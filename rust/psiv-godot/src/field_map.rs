//! The field's map picture, its priority overlay, and the NPC sprite nodes.
//!
//! Split from the Godot bridge so the bridge stays below the repository's
//! one-thousand-line maintenance limit. The party sprite and the per-frame
//! animation half of the same drawing path stay in `field_visuals.rs`.

use godot::classes::image::Format;
use godot::classes::{Image, ImageTexture, Material, Shader, ShaderMaterial, Sprite2D};
use godot::prelude::*;

use psiv_frame::animation::DebugCampReceiptPin;
use psiv_frame::map::{
    MAP_COLOURS, MapImageSource, MapPlan, MapPlane, TileAtlas, map_image_source, map_palette,
};
use psiv_frame::sprites::MapObject;

use super::Field;
use super::pack_assets::PackAssets;
use super::view::{NpcNode, SpriteStrip, StripNode};

impl Field {
    /// Loads the current map's PNG and rebuilds NPC sprites.
    pub(crate) fn load_map_visuals(&mut self) {
        self.refresh_party_sheets();
        let Some(session) = self.session.as_ref() else {
            return;
        };
        let camp_open = session.camp_view().is_some();
        let runtime = session.runtime();
        self.map_art_frames.clear();
        self.overlay_art_frames.clear();
        self.map_art_frame = 0;
        for node in &mut self.belt_tile_nodes {
            node.queue_free();
        }
        self.belt_tile_nodes.clear();
        self.belt_tile_texture = None;
        self.belt_tile_indexed = false;
        self.belt_atlas = None;
        self.belt_revision = 0;
        let id = runtime.map_id().0;
        let active_art_frame = usize::from(runtime.tile_art_frame());
        let palette_images = runtime.map_record().map(|r| &r.map_update_images);
        let plan = MapPlan::new(runtime);
        // Map pictures draw from the live CRAM only once it holds the map's
        // palette; a record without the 64-word shadow keeps its baked
        // colours on every picture (base, overlay, variant, patch atlas).
        let cram = runtime.cram();
        let (live, words) = (cram.live, cram.words);
        let mut any_indexed = false;
        // Surface every gap the effect layer knows about — silence here
        // would read as "fully patched" when it is not.
        let fx = runtime.map_effects();
        for skipped in &runtime.map_updates().unsupported {
            godot_warn!(
                "map {id:#05x}: update {:#04x} requires {} (#41)",
                skipped.index,
                skipped.missing
            );
        }
        if fx.unresolved_layout_writes > 0 {
            godot_warn!(
                "map {id:#05x}: {} layout write(s) active but unresolved - collision/visual patch pending pack support",
                fx.unresolved_layout_writes
            );
        }
        if fx.undecoded_entries > 0 {
            godot_print!(
                "map {id:#05x}: {} undecoded effect entr(ies) - possibly incompletely patched",
                fx.undecoded_entries
            );
        }
        if fx.variant.is_some() {
            godot_print!("map {id:#05x}: layout variant active");
        }

        let ctx = MapLayerContext {
            assets: &self.pack_assets,
            palette_images,
            atlas: plan.atlas.as_ref(),
            blits: plan.writes,
            live,
            map_id: id,
        };

        match plan.base {
            Some(plane) => {
                if let Some(layer) = load_map_layer(&ctx, plane, false)
                    && let Some(sprite) = self.map_sprite.as_mut()
                {
                    sprite.set_texture(&layer.texture);
                    self.map_palette.attach(sprite, layer.indexed);
                    any_indexed |= layer.indexed;
                    // A scene's InitVramAndCram, ClearPlanes or picture DMA may
                    // have blanked the field; a map redraw is what restores it
                    // — the actor sprites ride the same reload.
                    sprite.set_visible(true);
                    self.presentation.visuals.restore_field_planes();
                    self.map_art_frames = layer.art_frames;
                }
            }
            None => {
                godot_error!("map {id:#05x} has no png declared in the pack");
            }
        }

        // The priority overlay: absent on the 22 maps with no priority tiles.
        if let Some(sprite) = self.overlay_sprite.as_mut() {
            match plan.priority {
                Some(plane) => {
                    if let Some(layer) = load_map_layer(&ctx, plane, true) {
                        sprite.set_texture(&layer.texture);
                        self.map_palette.attach(sprite, layer.indexed);
                        any_indexed |= layer.indexed;
                        sprite.set_visible(true);
                        self.overlay_art_frames = layer.art_frames;
                    }
                }
                None => sprite.set_visible(false),
            }
        }

        if let Some(name) = plan.belt_image {
            let source = map_image_source(live, palette_images, name);
            let (loaded, indexed) = load_map_image(&self.pack_assets, source, name);
            if let Some(image) = loaded
                && let Some(texture) = ImageTexture::create_from_image(&image)
            {
                self.belt_tile_texture = Some(texture);
                self.belt_tile_indexed = indexed;
                any_indexed |= indexed;
                self.belt_atlas = plan.atlas;
            }
        }

        // Every indexed picture draws its first frame in the words it was
        // loaded under, whatever the field's own copy of the CRAM still
        // holds this frame.
        if any_indexed {
            self.map_palette.upload_now(&words);
        }

        for NpcNode { node, .. } in &mut self.npc_nodes {
            node.queue_free();
        }
        self.npc_nodes.clear();

        // Gather NPC draw info first; borrowing data and adding children at
        // the same time fights the base borrow. Invisible triggers (no
        // sprite) still block in the engine, exactly like the cartridge's
        // invisible objects, but draw nothing; despawned objects (engine
        // `active` false) draw nothing either, which is what keeps Alys's old
        // self from resurrecting on rebuild (`map_objects`).
        let draws: Vec<MapObject> = self.animation.objects().cloned().collect();
        let missing: Vec<String> = draws
            .iter()
            .filter(|d| !self.sheet_views.contains_key(&d.sheet))
            .map(|d| d.sheet.clone())
            .collect();
        for sheet_id in missing {
            if let Some(sheet) = runtime.data().sheet(&sheet_id) {
                if let Some(view) = SpriteStrip::from_sheet(&self.pack_assets, sheet) {
                    self.sheet_views.insert(sheet_id, view);
                } else {
                    godot_error!("sheet {sheet_id} png failed to load");
                }
            }
        }

        let map_id = runtime.map_id().0;
        let field_suspended = runtime.field_suspended();
        let camp_receipt =
            crate::boot::debug_camp_fixture().then_some(DebugCampReceiptPin::tape_22());
        for draw in draws {
            let Some(view) = self.sheet_views.get(&draw.sheet) else {
                continue;
            };
            let mut node = StripNode::alloc(5);
            let pinned = camp_receipt.and_then(|pin| {
                pin.frame(map_id, camp_open, field_suspended, draw.index, &draw.sheet)
            });
            let (frame, anchor) = match self.animation.npc(draw.index) {
                Some(pose) => (
                    pose.try_frame(&view.sequences, pinned),
                    pose.moved_to().unwrap_or(draw.anchor),
                ),
                None => (
                    Some(pinned.unwrap_or_else(|| view.frame_at(&draw.idle, 0))),
                    draw.anchor,
                ),
            };
            if let Some(frame) = frame {
                view.apply(&mut node, frame, &self.cram.borrow());
            } else {
                godot_error!(
                    "npc {} sheet {} missing strip frame for tracked mapping",
                    draw.index,
                    draw.sheet
                );
                node.set_visible(false);
            }
            node.set_position(view.node_position(anchor));
            self.base_mut().add_child(node.node());
            self.npc_nodes.push(NpcNode {
                node,
                sheet: draw.sheet,
                index: draw.index,
                base: draw.anchor,
            });
        }
        self.apply_map_art_frame(active_art_frame);
        self.sync_belt_tiles();
    }

    /// Updates conveyor-belt overlay sprites whenever the runtime's even-frame
    /// belt blit list advances (`MapUpdateView::belt_revision`, `#99`).
    pub(crate) fn sync_belt_tiles(&mut self) {
        let Some(texture) = self.belt_tile_texture.clone() else {
            return;
        };
        let (Some(atlas), Some(session)) = (&self.belt_atlas, &self.session) else {
            return;
        };
        let updates = session.runtime().map_updates();
        if updates.belt_revision == self.belt_revision {
            return;
        }
        self.belt_revision = updates.belt_revision;
        let blits: Vec<_> = updates
            .belt_blits
            .iter()
            .map(|&write| atlas.resolve(write))
            .collect();
        while self.belt_tile_nodes.len() > blits.len() {
            if let Some(mut node) = self.belt_tile_nodes.pop() {
                node.queue_free();
            }
        }
        while self.belt_tile_nodes.len() < blits.len() {
            let mut node = Sprite2D::new_alloc();
            node.set_centered(false);
            node.set_z_index(1);
            node.set_region_enabled(true);
            node.set_texture(&texture);
            if self.belt_tile_indexed {
                self.map_palette.attach(&mut node, true);
            }
            self.base_mut().add_child(&node);
            self.belt_tile_nodes.push(node);
        }
        for (node, tile) in self.belt_tile_nodes.iter_mut().zip(blits) {
            let tile = match tile {
                Ok(tile) => tile,
                Err(error) => {
                    godot_error!("belt: {error}");
                    node.set_visible(false);
                    continue;
                }
            };
            node.set_position(Vector2::new(tile.x as f32, tile.y as f32));
            node.set_region_rect(Rect2::new(
                Vector2::new(tile.source_x as f32, 0.0),
                Vector2::splat(tile.edge as f32),
            ));
            node.set_visible(true);
        }
    }

    /// Swaps the map and priority-overlay textures to match the runtime's
    /// live tile-DMA art-cycle frame (`Runtime::tile_art_frame`), leaving the
    /// live CRAM palette material intact.
    pub(crate) fn sync_map_art_frame(&mut self) {
        let Some(frame) = self
            .session
            .as_ref()
            .map(|session| usize::from(session.runtime().tile_art_frame()))
        else {
            return;
        };
        if frame != self.map_art_frame {
            self.apply_map_art_frame(frame);
        }
    }

    fn apply_map_art_frame(&mut self, frame: usize) {
        self.map_art_frame = frame;
        if let (Some(sprite), Some(texture)) =
            (self.map_sprite.as_mut(), self.map_art_frames.get(frame))
        {
            sprite.set_texture(texture);
        }
        if let (Some(sprite), Some(texture)) = (
            self.overlay_sprite.as_mut(),
            self.overlay_art_frames.get(frame),
        ) {
            sprite.set_texture(texture);
        }
    }
}

/// Blits active `patch_tiles` onto `image`, normalizing both images to `RGBA8`
/// first when their formats differ (for example an RGB8 mod map PNG paired with
/// an RGBA8 base patch atlas).
fn blit_patch_tiles(
    image: &mut Gd<Image>,
    atlas_img: &Gd<Image>,
    tiles: &TileAtlas,
    blits: &[(u32, u32, u32)],
    log_missing: bool,
) {
    let mut converted_atlas: Option<Gd<Image>> = None;
    let src: &Gd<Image> = if image.get_format() != atlas_img.get_format() {
        image.convert(Format::RGBA8);
        let mut copy = atlas_img.duplicate_resource();
        copy.convert(Format::RGBA8);
        converted_atlas.insert(copy)
    } else {
        atlas_img
    };
    for &write in blits {
        let tile = match tiles.resolve(write) {
            Ok(tile) => tile,
            Err(error) => {
                if log_missing {
                    godot_error!("{error}");
                }
                continue;
            }
        };
        image.blit_rect(
            src,
            Rect2i::new(Vector2i::new(tile.source_x, 0), Vector2i::splat(tile.edge)),
            Vector2i::new(tile.x, tile.y),
        );
    }
}

struct MapLayerContext<'a> {
    assets: &'a PackAssets,
    palette_images: Option<&'a std::collections::BTreeMap<String, String>>,
    atlas: Option<&'a TileAtlas>,
    blits: &'a [(u32, u32, u32)],
    live: bool,
    map_id: u16,
}

struct LoadedMapLayer {
    texture: Gd<ImageTexture>,
    indexed: bool,
    art_frames: Vec<Gd<ImageTexture>>,
}

fn load_map_layer(
    ctx: &MapLayerContext<'_>,
    plane: MapPlane<'_>,
    overlay: bool,
) -> Option<LoadedMapLayer> {
    let name = plane.name;
    let source = map_image_source(ctx.live, ctx.palette_images, name);
    let (loaded, indexed) = load_map_image(ctx.assets, source, name);
    let Some(mut image) = loaded else {
        if overlay {
            godot_error!("could not load overlay {name}");
        } else {
            godot_error!("could not load map image {name}");
        }
        return None;
    };
    // Load the atlas once for every picture in this plane's cycle. A
    // modded RGB map needs its baked atlas even with a live CRAM.
    let patch = match (ctx.atlas, plane.patches) {
        (Some(tiles), Some(atlas_png)) => {
            let source = map_image_source(indexed, ctx.palette_images, atlas_png);
            match load_map_image(ctx.assets, source, atlas_png) {
                (Some(atlas_img), atlas_indexed) if atlas_indexed == indexed => {
                    blit_patch_tiles(&mut image, &atlas_img, tiles, ctx.blits, !overlay);
                    if !overlay {
                        godot_print!(
                            "map {:#05x}: {} patch tile(s) applied",
                            ctx.map_id,
                            ctx.blits.len()
                        );
                    }
                    Some((tiles, atlas_img))
                }
                (Some(_), _) => {
                    godot_error!("patch atlas {atlas_png} does not match the map's colours");
                    None
                }
                (None, _) => {
                    godot_error!("could not load patch atlas {atlas_png}");
                    None
                }
            }
        }
        _ => None,
    };
    let Some(texture) = ImageTexture::create_from_image(&image) else {
        if overlay {
            godot_error!("could not texture overlay {name}");
        }
        return None;
    };
    let art_frames = build_art_cycle_textures(ctx, plane, &texture, indexed, patch);
    Some(LoadedMapLayer {
        texture,
        indexed,
        art_frames,
    })
}

fn build_art_cycle_textures(
    ctx: &MapLayerContext<'_>,
    plane: MapPlane<'_>,
    base_texture: &Gd<ImageTexture>,
    base_indexed: bool,
    patch: Option<(&TileAtlas, Gd<Image>)>,
) -> Vec<Gd<ImageTexture>> {
    plane
        .cycle
        .iter()
        .map(|frame_name| {
            if frame_name == plane.name {
                return base_texture.clone();
            }
            let source = map_image_source(base_indexed, ctx.palette_images, frame_name);
            let (loaded, frame_indexed) = load_map_image(ctx.assets, source, frame_name);
            if frame_indexed != base_indexed {
                godot_error!("art-cycle frame {frame_name} does not match the map's colours");
                return base_texture.clone();
            }
            let Some(mut image) = loaded else {
                godot_error!("could not load art-cycle frame {frame_name}");
                return base_texture.clone();
            };
            if let Some((tiles, atlas_img)) = &patch {
                blit_patch_tiles(&mut image, atlas_img, tiles, ctx.blits, false);
            }
            ImageTexture::create_from_image(&image).unwrap_or_else(|| {
                godot_error!("could not texture art-cycle frame {frame_name}");
                base_texture.clone()
            })
        })
        .collect()
}

/// The map shader. Indexed textures are an additive pack input. Timing,
/// gates and colour writes have already been decided by the runtime; the
/// shader only looks up a slot among the map's [`MAP_COLOURS`]
/// ([`map_palette`], the software map layer's rule too).
fn map_palette_shader() -> String {
    format!(
        r#"
shader_type canvas_item;
render_mode unshaded;
uniform vec4 palette[{MAP_COLOURS}];
void fragment() {{
    vec4 pixel = texture(TEXTURE, UV);
    int slot = clamp(int(round(pixel.r * 255.0)), 0, {last});
    COLOR = vec4(palette[slot].rgb, pixel.a);
}}
"#,
        last = MAP_COLOURS - 1
    )
}

/// The picture `name` from `source` ([`map_image_source`]; a
/// [`MapImageSource::Rewrite`] reads its indices through
/// [`crate::cram_art::load_index_image`]), with whether its pixels are
/// palette indices for the map shader. A picture that is not an indexed PNG
/// falls back to its baked colours.
fn load_map_image(
    assets: &PackAssets,
    source: MapImageSource<'_>,
    name: &str,
) -> (Option<Gd<Image>>, bool) {
    match source {
        MapImageSource::PackIndex(indexed) => (assets.load_image(indexed), true),
        MapImageSource::Rewrite => match crate::cram_art::load_index_image(assets, name) {
            Some(image) => (Some(image), true),
            None => (assets.load_image(name), false),
        },
        MapImageSource::Baked => (assets.load_image(name), false),
    }
}

/// The one material every indexed map picture draws through: the base map,
/// its priority overlay and the conveyor-belt tiles all read lines 0 and 1
/// of the CRAM, so one shader serves them all and compiles once. The palette
/// is uploaded only when the field's CRAM line 0 or 1 generation moves
/// (`CramState::line_generation`).
#[derive(Default)]
pub(crate) struct MapPaletteMaterial {
    material: Option<Gd<ShaderMaterial>>,
    /// The CRAM line 0 and 1 generations the material holds, if any.
    uploaded: Option<(u64, u64)>,
}

impl MapPaletteMaterial {
    /// The material, made on first use.
    fn material(&mut self) -> Gd<ShaderMaterial> {
        self.material
            .get_or_insert_with(|| {
                let mut shader = Shader::new_gd();
                shader.set_code(&map_palette_shader());
                let mut material = ShaderMaterial::new_gd();
                material.set_shader(&shader);
                material
            })
            .clone()
    }

    /// Draws `sprite` through the palette when its picture is `indexed`,
    /// and in the picture's baked colours otherwise.
    pub(crate) fn attach(&mut self, sprite: &mut Gd<Sprite2D>, indexed: bool) {
        if indexed {
            sprite.set_material(&self.material());
        } else {
            sprite.set_material(Gd::<Material>::null_arg());
        }
    }

    /// Points the material at `words` now (a map load, whose pictures draw
    /// in the runtime's words before the field's copy takes them), and has
    /// the next [`MapPaletteMaterial::upload`] send its generation's words.
    pub(crate) fn upload_now(&mut self, words: &[u16; 64]) {
        let mut material = self.material();
        material.set_shader_parameter("palette", &map_palette_colors(words).to_variant());
        self.uploaded = None;
    }

    /// Points the material at `cram`'s lines 0 and 1 unless it already
    /// holds their generations. Nothing to do before any picture drew indexed.
    pub(crate) fn upload(&mut self, cram: &crate::cram_art::CramState) {
        let key = (cram.line_generation(0), cram.line_generation(1));
        if self.uploaded == Some(key) {
            return;
        }
        let Some(material) = self.material.as_mut() else {
            return;
        };
        material.set_shader_parameter("palette", &map_palette_colors(cram.words()).to_variant());
        self.uploaded = Some(key);
    }
}

/// The map shader's palette: lines 0 and 1 of `words` ([`map_palette`]).
fn map_palette_colors(words: &[u16; 64]) -> PackedColorArray {
    let mut colors = PackedColorArray::new();
    for [r, g, b] in map_palette(words) {
        colors.push(Color::from_rgba8(r, g, b, 255));
    }
    colors
}
