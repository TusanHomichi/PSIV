//! Present the guild board with a separate material on each palette line.
//! Layout and row selection are shared with the software renderer.

use std::rc::Rc;

use godot::classes::{INode2D, Node2D};
use godot::prelude::*;

use psiv_data::GuildBoard;
use psiv_runtime::JobBoardView;

use crate::Field;
use crate::window_chrome::init_overlay_node;
use crate::window_layer::WindowLayer;
use crate::window_palette::WindowNode;
use psiv_frame::camp::{BoardQuads, CampChrome};

/// The board's three layers, made on first use.
struct Layers {
    window: Gd<WindowLayer>,
    done: Gd<WindowLayer>,
    closed: Gd<WindowLayer>,
}

/// The board node. `Field` owns it and hands it the session's view each frame.
#[derive(GodotClass)]
#[class(base=Node2D)]
pub(crate) struct JobBoardScreen {
    base: Base<Node2D>,
    chrome: Option<Rc<CampChrome>>,
    guild: Option<GuildBoard>,
    view: Option<JobBoardView>,
    layers: Option<Layers>,
}

#[godot_api]
impl INode2D for JobBoardScreen {
    fn init(base: Base<Node2D>) -> Self {
        JobBoardScreen {
            base,
            chrome: None,
            guild: None,
            view: None,
            layers: None,
        }
    }

    fn ready(&mut self) {
        init_overlay_node(&mut self.base_mut());
        self.layers();
    }
}

impl JobBoardScreen {
    /// Loads the shared window art and keeps the pack's board.
    pub(crate) fn configure(&mut self, chrome: Option<Rc<CampChrome>>, guild: Option<GuildBoard>) {
        self.chrome = chrome;
        self.guild = guild;
    }

    fn layers(&mut self) -> &mut Layers {
        if self.layers.is_none() {
            let layers = Layers {
                window: WindowLayer::named("Window"),
                done: WindowLayer::named("Done"),
                closed: WindowLayer::named("Closed"),
            };
            for layer in [&layers.window, &layers.done, &layers.closed] {
                self.base_mut().add_child(layer);
            }
            self.layers = Some(layers);
        }
        self.layers.as_mut().expect("made above")
    }

    /// The layer that draws `node`'s art; the window layer for a node that
    /// is not the board's.
    pub(crate) fn layer(&mut self, node: WindowNode) -> Gd<WindowLayer> {
        let layers = self.layers();
        match node {
            WindowNode::JobDone => layers.done.clone(),
            WindowNode::JobClosed => layers.closed.clone(),
            _ => layers.window.clone(),
        }
    }

    /// Shows the session's board, or hides the node when there is none, at
    /// the retail surface's top-left.
    pub(crate) fn sync(&mut self, view: Option<&JobBoardView>, top_left: Option<Vector2>) {
        if view != self.view.as_ref() {
            self.view = view.cloned();
            let quads = self.quads();
            let layers = self.layers();
            layers.window.bind_mut().show(quads.window);
            layers.done.bind_mut().show(quads.done);
            layers.closed.bind_mut().show(quads.closed);
        }
        let visible = view.is_some_and(|view| view.columns > 0);
        self.base_mut().set_visible(visible);
        if visible && let Some(top_left) = top_left {
            self.base_mut().set_position(top_left);
        }
    }

    fn quads(&self) -> BoardQuads {
        let (Some(chrome), Some(guild), Some(view)) = (
            self.chrome.as_deref(),
            self.guild.as_ref(),
            self.view.as_ref(),
        ) else {
            return BoardQuads::default();
        };
        let quads = chrome.guild_board(guild, view);
        for row in &quads.missing_names {
            godot_error!("guild board row {row} has no job name in guild/guild.json");
        }
        quads
    }
}

impl Field {
    /// Hands the board node what the session shows, over the camera's frame.
    pub(crate) fn present_job_board(&mut self) {
        let top_left = self.surface_top_left();
        let view = self
            .session
            .as_ref()
            .and_then(|session| session.job_board_view());
        if let Some(screen) = self.job_board.as_mut() {
            screen.bind_mut().sync(view, top_left);
        }
    }
}
