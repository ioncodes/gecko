use std::sync::Arc;

use backend_wgpu::sink::viewport_for_aspect;
use iced::advanced::graphics::Viewport;
use iced::widget::shader::{self, Pipeline, Primitive, Program, Shader};
use iced::{Point, Rectangle, Size, mouse, window};

use crate::app::Message;
use crate::keybinds::Hotkey;
use crate::player::MouseCapture;
use crate::player::state::{self, PlayerState};

pub fn shader_widget(state: Arc<PlayerState>, window: window::Id, captured: bool) -> Shader<Message, PlayerProgram> {
    Shader::new(PlayerProgram {
        state,
        window,
        captured,
    })
    .width(iced::Length::Fill)
    .height(iced::Length::Fill)
}

fn hotkey_message(hotkey: Hotkey, window: window::Id) -> Message {
    match hotkey {
        Hotkey::Pause => Message::PlayerTogglePause(window),
        Hotkey::Uncapped => Message::PlayerToggleUncapped(window),
        Hotkey::Fullscreen => Message::PlayerToggleFullscreen(window),
        Hotkey::Overlay => Message::PlayerToggleOverlay(window),
        Hotkey::Screenshot => Message::PlayerScreenshot(window),
        Hotkey::SaveState => Message::PlayerSaveState(window),
        Hotkey::LoadState => Message::PlayerLoadState(window),
        Hotkey::ReleaseMouse => Message::PlayerCaptureMouse(window, false),
    }
}

pub struct PlayerProgram {
    state: Arc<PlayerState>,
    window: window::Id,
    captured: bool,
}

impl Program<Message> for PlayerProgram {
    type State = ();
    type Primitive = PlayerPrimitive;

    fn draw(&self, _state: &Self::State, _cursor: mouse::Cursor, _bounds: Rectangle) -> Self::Primitive {
        PlayerPrimitive {
            state: self.state.clone(),
        }
    }

    fn update(
        &self,
        _state: &mut Self::State,
        event: &iced::Event,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> Option<shader::Action<Message>> {
        match event {
            iced::Event::Keyboard(kbd) => match kbd {
                iced::keyboard::Event::KeyPressed {
                    physical_key, repeat, ..
                } => {
                    let message = match state::physical_to_code(physical_key) {
                        Some(_) if *repeat => None,
                        Some(code) => match self.state.hotkey(code) {
                            Some(hotkey) => Some(self::hotkey_message(hotkey, self.window)),
                            None => {
                                self.state.handle_keyboard(code, true);
                                None
                            }
                        },
                        None => None,
                    };

                    match message {
                        Some(message) => Some(shader::Action::publish(message)),
                        None => Some(shader::Action::request_redraw()),
                    }
                }
                iced::keyboard::Event::KeyReleased { physical_key, .. } => {
                    if let Some(code) = state::physical_to_code(physical_key) {
                        self.state.handle_keyboard(code, false);
                    }
                    Some(shader::Action::request_redraw())
                }
                _ => None,
            },
            iced::Event::Mouse(ev) => match ev {
                iced::mouse::Event::CursorMoved { position } => {
                    let (vx, vy, vw, vh) = viewport_for_aspect(
                        (bounds.width.round() as u32, bounds.height.round() as u32),
                        self.state.aspect(),
                    );
                    let picture = Size::new(vw.max(1.0), vh.max(1.0));
                    let p = Point::new(position.x - bounds.x, position.y - bounds.y);

                    if self.captured {
                        return Some(shader::Action::publish(Message::PlayerPointerMotion(
                            self.window,
                            p,
                            picture,
                        )));
                    }

                    if cursor.is_over(bounds) {
                        let aim = ((p.x - vx) / picture.width, (p.y - vy) / picture.height);
                        self.state.set_ir_pointer(aim, p);
                    } else {
                        self.state.clear_ir_pointer();
                    }
                    Some(shader::Action::request_redraw())
                }
                iced::mouse::Event::CursorLeft => {
                    self.state.clear_ir_pointer();
                    Some(shader::Action::request_redraw())
                }
                iced::mouse::Event::ButtonPressed(button) if cursor.is_over(bounds) => {
                    self.state.handle_mouse_button(*button, true);

                    match self.captured {
                        true => Some(shader::Action::request_redraw()),
                        false => Some(shader::Action::publish(Message::PlayerCaptureMouse(self.window, true))),
                    }
                }
                iced::mouse::Event::ButtonPressed(_) => Some(shader::Action::request_redraw()),
                iced::mouse::Event::ButtonReleased(button) => {
                    self.state.handle_mouse_button(*button, false);
                    Some(shader::Action::request_redraw())
                }
                _ => None,
            },
            iced::Event::Window(event) => match event {
                window::Event::Moved(_) | window::Event::Resized(_)
                    if self.captured && MouseCapture::RECLIP_ON_MOVE =>
                {
                    Some(shader::Action::publish(Message::PlayerCaptureMouse(self.window, true)))
                }
                window::Event::Focused => Some(shader::Action::publish(Message::PlayerFocused(self.window, true))),
                window::Event::Unfocused => Some(shader::Action::publish(Message::PlayerFocused(self.window, false))),
                _ => None,
            },
            _ => None,
        }
    }

    fn mouse_interaction(&self, _state: &Self::State, bounds: Rectangle, cursor: mouse::Cursor) -> mouse::Interaction {
        if self.captured && cursor.is_over(bounds) {
            mouse::Interaction::Hidden
        } else {
            mouse::Interaction::None
        }
    }
}

#[derive(Debug)]
pub struct PlayerPrimitive {
    state: Arc<PlayerState>,
}

impl Primitive for PlayerPrimitive {
    type Pipeline = PlayerPipeline;

    fn prepare(
        &self,
        pipeline: &mut Self::Pipeline,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        _bounds: &Rectangle,
        _viewport: &Viewport,
    ) {
        PlayerState::start_boot(&self.state, device, queue, pipeline.format);
    }

    fn render(
        &self,
        _pipeline: &Self::Pipeline,
        encoder: &mut wgpu::CommandEncoder,
        target: &wgpu::TextureView,
        clip_bounds: &Rectangle<u32>,
    ) {
        self.state.blit(
            encoder,
            target,
            (clip_bounds.width.max(1), clip_bounds.height.max(1)),
            wgpu::LoadOp::Load,
        );
    }
}

#[derive(Debug)]
pub struct PlayerPipeline {
    format: wgpu::TextureFormat,
}

impl Pipeline for PlayerPipeline {
    fn new(_device: &wgpu::Device, _queue: &wgpu::Queue, format: wgpu::TextureFormat) -> Self {
        Self { format }
    }
}
