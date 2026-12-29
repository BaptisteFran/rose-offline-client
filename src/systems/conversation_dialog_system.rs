use std::sync::Arc;

use bevy::{
    ecs::system::SystemParam,
    input::keyboard::ScanCode,
    math::Vec3Swizzles,
    prelude::{Entity, EventReader, Events, Input, KeyCode, Local, Query, Res, ResMut, With},
    window::{CursorGrabMode, PrimaryWindow, Window},
};
use bevy_egui::{egui, EguiContext};
use rose_file_readers::{ConFile, ConMessageType, LtbFile};

use crate::{
    components::{ClientEntityName, PlayerCharacter, Position},
    events::ConversationDialogEvent,
    player_audit::{self, LocalPlayerAction},
    scripting::{
        lua4::{Lua4Function, Lua4VM, Lua4VMError, Lua4VMRustClosures, Lua4Value},
        LuaGameConstants, LuaGameFunctions, LuaQuestFunctions, LuaUserValueEntity,
        ScriptFunctionContext, ScriptFunctionResources,
    },
    ui::{ui_modal_open, UiStateWindows},
    Config, VfsResource,
};
#[cfg(feature = "rmlui")]
use crate::{rmlui::RmlUiPort, ui::UiStateDragAndDrop};

mod presentation;
use presentation::{InputPage, Surface};

const MAX_TALK_DISTANCE: f32 = 400.0;
const MAX_MENU_DEPTH: usize = 32;
const LTB_ENGLISH_COLUMN: usize = 2;
const MESSAGE_BODY_COLOR: egui::Color32 = egui::Color32::from_rgb(240, 240, 240);

type EventObject = Arc<dyn std::any::Any + Send + Sync>;

struct GeneratedDialogResponse {
    text: String,
    action_function: String,
    menu_index: i32,
}

#[derive(Default)]
struct GeneratedDialog {
    message: egui::text::LayoutJob,
    responses: Vec<GeneratedDialogResponse>,
}

pub struct ConversationDialogState {
    player_entity: Entity,
    owner_entity: Option<Entity>,
    con_file: ConFile,
    generated_dialog: GeneratedDialog,
    lua_vm: Lua4VM,
    event_object_handle: EventObject,
}

struct LuaVMContext<'a, 'w1, 's1, 'w2, 's2> {
    function_context: &'a mut ScriptFunctionContext<'w1, 's1>,
    function_resources: &'a ScriptFunctionResources<'w2, 's2>,
    game_constants: &'a LuaGameConstants,
    game_functions: &'a LuaGameFunctions,
    quest_functions: &'a LuaQuestFunctions,
}

impl Lua4VMRustClosures for LuaVMContext<'_, '_, '_, '_, '_> {
    fn call_rust_closure(
        &mut self,
        name: &str,
        parameters: Vec<Lua4Value>,
    ) -> Result<Vec<Lua4Value>, Lua4VMError> {
        if let Some(closure) = self.quest_functions.closures.get(name) {
            Ok(closure(
                self.function_resources,
                self.function_context,
                parameters,
            ))
        } else if let Some(closure) = self.game_functions.closures.get(name) {
            Ok(closure(
                self.function_resources,
                self.function_context,
                parameters,
            ))
        } else {
            Err(Lua4VMError::GlobalNotFound(name.to_string()))
        }
    }
}

fn expand_dialog_text(message: &str, name: &str, level: u32, revive_zone: Option<&str>) -> String {
    lazy_static::lazy_static! {
        static ref PLACEHOLDER: regex::Regex = regex::Regex::new(r"<(?:NAME|LEVEL|REVIVE_ZONE)>").unwrap();
    }
    PLACEHOLDER
        .replace_all(message, |capture: &regex::Captures| match &capture[0] {
            "<NAME>" => name.to_owned(),
            "<LEVEL>" => level.to_string(),
            "<REVIVE_ZONE>" => revive_zone.unwrap_or("<REVIVE_ZONE>").to_owned(),
            _ => unreachable!(),
        })
        .into_owned()
}

fn ltb_text(ltb: &LtbFile, id: u32) -> Option<String> {
    let row = id as usize;
    if row >= ltb.rows || LTB_ENGLISH_COLUMN >= ltb.columns {
        return None;
    }
    let mut text = ltb.get_string(row, LTB_ENGLISH_COLUMN)?;
    text.truncate(text.trim_end_matches('\0').len());
    (!text.trim().is_empty()).then_some(text)
}

impl LuaVMContext<'_, '_, '_, '_, '_> {
    fn dialog_text(&self, id: u32) -> Option<String> {
        let game_data = &self.function_resources.game_data;
        let text = ltb_text(&game_data.ltb_event, id)?;
        let Ok(player) = self.function_context.query_player.get_single() else {
            return Some(text);
        };
        let zone = game_data
            .zone_list
            .get_zone(player.character_info.revive_zone_id)
            .map(|zone| zone.name)
            .filter(|name| !name.is_empty());
        Some(expand_dialog_text(
            &text,
            &player.character_info.name,
            player.level.level,
            zone,
        ))
    }
}

fn message_layout_job(message: &str) -> egui::text::LayoutJob {
    use egui::{text::TextFormat, Color32};

    lazy_static::lazy_static! {
        static ref TAG: regex::Regex = regex::Regex::new(r"(?i)\{(/?)(br|b|sf|fc)(?:=([0-9]+))?\}").unwrap();
    }
    // RoseFormat's web palette, legible against the dark native panel.
    const COLORS: [Color32; 8] = [
        MESSAGE_BODY_COLOR,
        Color32::WHITE,
        Color32::from_rgb(255, 230, 120),
        Color32::from_rgb(120, 200, 255),
        Color32::from_rgb(120, 220, 120),
        Color32::from_rgb(255, 120, 120),
        Color32::from_rgb(255, 180, 80),
        Color32::from_rgb(200, 120, 255),
    ];
    let mut job = egui::text::LayoutJob::default();
    let mut format = TextFormat::simple(egui::FontId::proportional(14.0), MESSAGE_BODY_COLOR);
    let mut colors = Vec::new();
    let mut emphasis = 0_usize;
    let mut start = 0;
    for tag in TAG.captures_iter(message) {
        let matched = tag.get(0).unwrap();
        if start < matched.start() {
            job.append(&message[start..matched.start()], 0.0, format.clone());
        }
        start = matched.end();
        let closing = &tag[1] == "/";
        match (tag[2].to_ascii_lowercase().as_str(), closing) {
            ("br", false) => job.append("\n", 0.0, format.clone()),
            ("fc", false) => {
                colors.push(format.color);
                if let Some(color) = tag
                    .get(3)
                    .and_then(|index| index.as_str().parse::<usize>().ok())
                    .and_then(|index| COLORS.get(index))
                {
                    format.color = *color;
                }
            }
            ("fc", true) => format.color = colors.pop().unwrap_or(MESSAGE_BODY_COLOR),
            ("b" | "sf", false) => emphasis += 1,
            ("b" | "sf", true) => emphasis = emphasis.saturating_sub(1),
            _ => {}
        }
        format.italics = emphasis > 0;
    }
    if start < message.len() {
        job.append(&message[start..], 0.0, format);
    }
    job
}

fn check_condition(
    lua_vm: &mut Lua4VM,
    context: &mut impl Lua4VMRustClosures,
    condition: &str,
    event: &EventObject,
) -> bool {
    if condition.is_empty() {
        return true;
    }
    match lua_vm.call_global_closure(context, condition, &[Lua4Value::UserData(event.clone())]) {
        Ok(result) => {
            result
                .first()
                .and_then(|value| value.to_i32().ok())
                .unwrap_or(0)
                >= 1
        }
        Err(error) => {
            log::error!(target: "con", "Error running conversation condition {condition}: {error}");
            false
        }
    }
}

impl GeneratedDialog {
    fn run_menu(
        &mut self,
        lua_vm: &mut Lua4VM,
        context: &mut LuaVMContext,
        con_file: &ConFile,
        event: &EventObject,
        menu_index: i32,
        depth: usize,
    ) -> bool {
        if depth >= MAX_MENU_DEPTH {
            log::warn!(target: "con", "Too many nested conversation menus at {menu_index}");
            return false;
        }
        let Some(menu) = usize::try_from(menu_index)
            .ok()
            .and_then(|index| con_file.menus.get(index))
        else {
            return false;
        };

        let mut any_added = false;
        for message in &menu.messages {
            if !check_condition(lua_vm, context, &message.condition_function, event) {
                continue;
            }
            let Some(text) = context.dialog_text(message.string_id) else {
                log::debug!(target: "con", "Missing LTB string {} in menu {menu_index}", message.string_id);
                continue;
            };
            let text = message_layout_job(&text);
            if text.text.trim().is_empty() {
                continue;
            }
            match message.message_type {
                ConMessageType::Close
                | ConMessageType::PlayerSelect
                | ConMessageType::JumpSelect => {
                    self.responses.push(GeneratedDialogResponse {
                        text: text.text,
                        action_function: message.action_function.clone(),
                        menu_index: message.message_value,
                    });
                }
                ConMessageType::NextMessage | ConMessageType::ShowMessage => {
                    self.message = text;
                    self.responses.clear();
                    self.run_menu(
                        lua_vm,
                        context,
                        con_file,
                        event,
                        message.message_value,
                        depth + 1,
                    );
                }
            }
            any_added = true;
        }
        any_added
    }
}

impl ConversationDialogState {
    fn open(
        con_file: ConFile,
        context: &mut LuaVMContext,
        player_entity: Entity,
        owner_entity: Option<Entity>,
    ) -> Option<Self> {
        let opening = con_file.initial_messages.first()?;
        let mut lua_vm = Lua4VM::new();
        for (name, value) in &context.game_constants.constants {
            lua_vm.set_global(name.clone(), value.clone());
        }
        for name in context
            .game_functions
            .closures
            .keys()
            .chain(context.quest_functions.closures.keys())
        {
            lua_vm.set_global(name.clone(), Lua4Value::RustClosure(name.clone()));
        }
        let script = Lua4Function::from_bytes(&con_file.script_binary).ok()?;
        lua_vm.call_lua_function(context, &script, &[]).ok()?;
        let event: EventObject = Arc::new(LuaUserValueEntity { owner_entity });
        let mut generated_dialog = GeneratedDialog::default();
        if !check_condition(&mut lua_vm, context, &opening.condition_function, &event)
            || !generated_dialog.run_menu(&mut lua_vm, context, &con_file, &event, 0, 0)
        {
            return None;
        }
        Some(Self {
            player_entity,
            owner_entity,
            con_file,
            generated_dialog,
            lua_vm,
            event_object_handle: event,
        })
    }

    fn choose(&mut self, index: usize, context: &mut LuaVMContext) -> bool {
        let Some(reply) = self.generated_dialog.responses.get(index) else {
            return true;
        };
        if !reply.action_function.is_empty() {
            // Quest choices reach QF_doQuestTrigger through Lua, as before;
            // the server evaluates and awards the quest's rewards.
            if let Err(error) = self.lua_vm.call_global_closure(
                context,
                &reply.action_function,
                &[Lua4Value::UserData(self.event_object_handle.clone())],
            ) {
                log::error!(target: "con", "Error running conversation action {}: {error}", reply.action_function);
            }
        }
        let menu = reply.menu_index;
        self.generated_dialog.responses.clear();
        self.generated_dialog.run_menu(
            &mut self.lua_vm,
            context,
            &self.con_file,
            &self.event_object_handle,
            menu,
            0,
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DialogChoice {
    Reply(usize),
    Close,
}

// Keep the physical row in hotbar order (1..9, then 0), including on AZERTY.
// Logical keypad digits continue to work as they did in the old egui dialog.
const MAC_DIGITS: [u32; 10] = [0x12, 0x13, 0x14, 0x15, 0x17, 0x16, 0x1a, 0x1c, 0x19, 0x1d];
const PC_DIGITS: [u32; 10] = [0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09, 0x0a, 0x0b];
const ROW_KEYS: [KeyCode; 10] = [
    KeyCode::Key1,
    KeyCode::Key2,
    KeyCode::Key3,
    KeyCode::Key4,
    KeyCode::Key5,
    KeyCode::Key6,
    KeyCode::Key7,
    KeyCode::Key8,
    KeyCode::Key9,
    KeyCode::Key0,
];
const PAD_KEYS: [KeyCode; 10] = [
    KeyCode::Numpad1,
    KeyCode::Numpad2,
    KeyCode::Numpad3,
    KeyCode::Numpad4,
    KeyCode::Numpad5,
    KeyCode::Numpad6,
    KeyCode::Numpad7,
    KeyCode::Numpad8,
    KeyCode::Numpad9,
    KeyCode::Numpad0,
];

fn numeric_choice(
    keys: &Input<KeyCode>,
    scans: &Input<ScanCode>,
    num_replies: usize,
) -> Option<DialogChoice> {
    let pressed = |index: usize| {
        keys.just_pressed(PAD_KEYS[index])
            || if cfg!(target_os = "macos") {
                scans.just_pressed(ScanCode(MAC_DIGITS[index]))
            } else if cfg!(any(target_os = "windows", target_os = "linux")) {
                scans.just_pressed(ScanCode(PC_DIGITS[index]))
            } else {
                keys.just_pressed(ROW_KEYS[index])
            }
    };
    if pressed(9) {
        Some(DialogChoice::Close)
    } else {
        (0..num_replies.min(9))
            .find(|&index| pressed(index))
            .map(DialogChoice::Reply)
    }
}

fn set_dialog_open(ctx: &egui::Context, open: bool) {
    ctx.data_mut(|data| data.insert_temp(egui::Id::new("rose_npc_conversation_open"), open));
}

fn can_use_shortcuts(ctx: &egui::Context, dialog_has_focus: bool) -> bool {
    (dialog_has_focus || !ctx.wants_keyboard_input())
        && !ctx.memory(|memory| memory.any_popup_open())
        && ctx.input(|input| {
            input.raw.focused
                && !input.raw.modifiers.ctrl
                && !input.raw.modifiers.alt
                && !input.raw.modifiers.mac_cmd
        })
}

#[derive(SystemParam)]
pub struct ConversationUi<'w, 's> {
    windows: Res<'w, UiStateWindows>,
    config: Res<'w, Config>,
    input: Local<'s, InputPage>,
    audit: Option<ResMut<'w, Events<LocalPlayerAction>>>,
    #[cfg(feature = "rmlui")]
    rml: Option<ResMut<'w, RmlUiPort>>,
    #[cfg(feature = "rmlui")]
    dnd: Res<'w, UiStateDragAndDrop>,
}

impl ConversationUi<'_, '_> {
    fn hide(&mut self, primary_down: bool) {
        self.input.present(None, primary_down);
        #[cfg(feature = "rmlui")]
        if let Some(port) = self.rml.as_deref_mut() {
            presentation::rml::hide(&mut port.conversation);
        }
    }
}

pub fn conversation_dialog_system(
    mut current: Local<Option<ConversationDialogState>>,
    mut window: Query<(&Window, &mut EguiContext), With<PrimaryWindow>>,
    mut dialog_events: EventReader<ConversationDialogEvent>,
    mut lua_function_context: ScriptFunctionContext,
    script_function_resources: ScriptFunctionResources,
    query_player_position: Query<(Entity, &Position), With<PlayerCharacter>>,
    query_position: Query<&Position>,
    query_name: Query<&ClientEntityName>,
    lua_game_constants: Res<LuaGameConstants>,
    lua_game_functions: Res<LuaGameFunctions>,
    lua_quest_functions: Res<LuaQuestFunctions>,
    vfs_resource: Res<VfsResource>,
    keys: Res<Input<KeyCode>>,
    scans: Res<Input<ScanCode>>,
    mut ui: ConversationUi,
) {
    let Ok((window, mut egui_context)) = window.get_single_mut() else {
        ui.hide(false);
        return;
    };
    let ctx = egui_context.get_mut();
    let primary_down = ctx.input(|input| input.pointer.primary_down());
    let Ok((player_entity, player_position)) = query_player_position.get_single() else {
        *current = None;
        dialog_events.clear();
        set_dialog_open(ctx, false);
        ui.hide(primary_down);
        return;
    };
    let in_range = |owner: Option<Entity>| {
        owner.is_none_or(|entity| {
            query_position.get(entity).is_ok_and(|npc| {
                npc.position
                    .xy()
                    .distance_squared(player_position.position.xy())
                    <= MAX_TALK_DISTANCE.powi(2)
            })
        })
    };
    if current.as_ref().is_some_and(|dialog| {
        dialog.player_entity != player_entity || !in_range(dialog.owner_entity)
    }) {
        player_audit::record(&mut ui.audit, "dialog_close.conversation");
        *current = None;
    }

    let mut context = LuaVMContext {
        function_context: &mut lua_function_context,
        function_resources: &script_function_resources,
        game_constants: &lua_game_constants,
        game_functions: &lua_game_functions,
        quest_functions: &lua_quest_functions,
    };
    let mut replaced = false;
    for event in dialog_events.iter() {
        replaced = true;
        let (owner_entity, path) = match event {
            ConversationDialogEvent::OpenNpcDialog(entity, path) => (Some(*entity), path),
            ConversationDialogEvent::OpenEventDialog(path) => (None, path),
        };
        if current.take().is_some() {
            player_audit::record(&mut ui.audit, "dialog_close.conversation");
        }
        if !in_range(owner_entity) {
            continue;
        }
        match vfs_resource.vfs.read_file::<ConFile, _>(path) {
            Ok(con_file) => {
                *context.function_context.conversation_owner = owner_entity;
                *current = ConversationDialogState::open(
                    con_file,
                    &mut context,
                    player_entity,
                    owner_entity,
                );
                if current.is_some() {
                    player_audit::record(&mut ui.audit, "dialog_open.conversation");
                }
                *context.function_context.conversation_owner = None;
            }
            Err(error) => log::debug!(target: "con", "Cannot load conversation {path:?}: {error}"),
        }
    }

    if replaced {
        ui.input.advance();
    }

    // Consumers of the numeric hotbar input must run after this system. Keep
    // the marker true for the closing frame too: the same digit must not
    // close the conversation and trigger a hotbar action in that frame.
    set_dialog_open(ctx, current.is_some());
    let Some(dialog) = current.as_mut() else {
        ui.hide(primary_down);
        return;
    };
    let title = dialog
        .owner_entity
        .and_then(|owner| query_name.get(owner).ok())
        .map_or("Conversation", |name| name.as_str());
    let modal = ui_modal_open(ctx, &ui.windows);
    #[cfg(feature = "rmlui")]
    let modal = modal
        || ui.rml.as_deref().is_some_and(|port| {
            port.message_box.visible || port.settings.visible || port.system_menu.visible
        });
    let enabled = !modal
        && window.focused
        && ctx.input(|input| input.raw.focused)
        && !ctx.memory(|memory| memory.any_popup_open());
    let pointer_available = enabled && window.cursor.grab_mode == CursorGrabMode::None;
    let num_replies = dialog.generated_dialog.responses.len();

    #[cfg(feature = "rmlui")]
    let mut rml = ui.rml.as_deref_mut().and_then(|port| {
        presentation::rml::Frame::new(port, ctx, &ui.windows, &ui.dnd, pointer_available)
    });
    #[cfg(feature = "rmlui")]
    let rml_choice = rml
        .as_mut()
        .map(|frame| frame.take_choice(&ui.input, num_replies));
    #[cfg(not(feature = "rmlui"))]
    let rml_choice: Option<Option<DialogChoice>> = None;

    let (choice, dialog_has_focus) = if let Some(choice) = rml_choice {
        (choice, false)
    } else if ui.windows.menu_open {
        ui.input.present(None, primary_down);
        (None, false)
    } else {
        let can_click = pointer_available && ui.input.can_click(Surface::Egui);
        let (choice, focus) = presentation::show_egui(
            ctx,
            title,
            &dialog.generated_dialog,
            ui.config.interface.ui_theme,
            ui.input.revision,
            pointer_available,
        );
        ui.input
            .present(pointer_available.then_some(Surface::Egui), primary_down);
        (choice.filter(|_| can_click), focus)
    };
    let choice = choice.or_else(|| {
        let accepts_keys = enabled
            && can_use_shortcuts(ctx, dialog_has_focus)
            && !keys.any_pressed([KeyCode::SuperLeft, KeyCode::SuperRight]);
        if accepts_keys {
            numeric_choice(&keys, &scans, num_replies)
        } else {
            None
        }
    });
    if let Some(choice) = choice {
        ui.input.advance();
        match choice {
            DialogChoice::Close => *current = None,
            DialogChoice::Reply(index) => {
                player_audit::record(&mut ui.audit, "conversation.reply");
                *context.function_context.conversation_owner = dialog.owner_entity;
                let keep_open = dialog.choose(index, &mut context);
                *context.function_context.conversation_owner = None;
                if !keep_open {
                    *current = None;
                }
            }
        }
        if current.is_none() {
            player_audit::record(&mut ui.audit, "dialog_close.conversation");
        }
    }
    #[cfg(feature = "rmlui")]
    if let Some(rml) = rml {
        rml.present(
            &mut ui.input,
            current
                .as_ref()
                .map(|dialog| (title, &dialog.generated_dialog)),
            primary_down,
            replaced && !ui.windows.menu_open,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ltb_text_strips_nul_and_expands_only_known_placeholders() {
        let data: Vec<_> = "Hello <NAME>, level <LEVEL> at <REVIVE_ZONE>. <OTHER> <\0"
            .encode_utf16()
            .collect();
        let ltb = LtbFile {
            rows: 1,
            columns: 3,
            cells: vec![(0, 0), (0, 0), (10, data.len() as u16)],
            data_offset: 10,
            data,
        };
        assert_eq!(
            expand_dialog_text(&ltb_text(&ltb, 0).unwrap(), "Arua", 12, Some("Zant")),
            "Hello Arua, level 12 at Zant. <OTHER> <"
        );
        assert_eq!(ltb_text(&ltb, 1), None);
        assert_eq!(ltb_text(&LtbFile::default(), 0), None);
    }

    #[test]
    fn formatted_text_keeps_prefixes_line_breaks_and_unknown_tags() {
        let job = message_layout_job("Hello {FC=2}Arua{/fc}{br}{sf}welcome{/sf} {unknown}");
        assert_eq!(job.text, "Hello Arua\nwelcome {unknown}");
        let color = job
            .sections
            .iter()
            .find(|section| &job.text[section.byte_range.clone()] == "Arua")
            .unwrap()
            .format
            .color;
        assert_eq!(color, egui::Color32::from_rgb(255, 230, 120));
    }

    #[test]
    fn condition_calls_existing_lua_vm_with_the_event_owner() {
        struct TestClosures(i32);
        impl Lua4VMRustClosures for TestClosures {
            fn call_rust_closure(
                &mut self,
                name: &str,
                args: Vec<Lua4Value>,
            ) -> Result<Vec<Lua4Value>, Lua4VMError> {
                assert_eq!(name, "native_check");
                assert_eq!(
                    args[0]
                        .to_user_type::<LuaUserValueEntity>()
                        .unwrap()
                        .owner_entity,
                    Some(Entity::from_raw(42))
                );
                Ok(vec![self.0.into()])
            }
        }
        use crate::scripting::lua4::Lua4Instruction::*;

        let mut vm = Lua4VM::new();
        vm.set_global(
            "native_check".into(),
            Lua4Value::RustClosure("native_check".into()),
        );
        vm.set_global(
            "TA_check".into(),
            Lua4Value::Closure(
                Arc::new(Lua4Function {
                    source: String::new(),
                    line: 0,
                    num_parameters: 1,
                    is_var_arg: false,
                    max_stack_size: 3,
                    local_vars: Vec::new(),
                    line_infos: Vec::new(),
                    constant_strings: vec!["native_check".into()],
                    constant_numbers: Vec::new(),
                    constant_functions: Vec::new(),
                    instructions: vec![
                        OP_GETGLOBAL(0),
                        OP_GETLOCAL(0),
                        OP_CALL(1, 1),
                        OP_RETURN(1),
                    ],
                }),
                Vec::new(),
            ),
        );
        let owner: EventObject = Arc::new(LuaUserValueEntity {
            owner_entity: Some(Entity::from_raw(42)),
        });
        assert!(check_condition(
            &mut vm,
            &mut TestClosures(1),
            "TA_check",
            &owner
        ));
        assert!(!check_condition(
            &mut vm,
            &mut TestClosures(-1),
            "TA_check",
            &owner
        ));
        assert!(!check_condition(
            &mut vm,
            &mut TestClosures(1),
            "missing",
            &owner
        ));
    }

    #[test]
    fn numeric_shortcuts_map_to_visible_reply_indices_or_close() {
        for index in 0..10 {
            let mut keys = Input::default();
            let mut scans = Input::default();
            if cfg!(target_os = "macos") {
                scans.press(ScanCode(MAC_DIGITS[index]));
            } else if cfg!(any(target_os = "linux", target_os = "windows")) {
                scans.press(ScanCode(PC_DIGITS[index]));
            } else {
                keys.press(ROW_KEYS[index]);
            }
            let expected = if index == 9 {
                DialogChoice::Close
            } else {
                DialogChoice::Reply(index)
            };
            assert_eq!(numeric_choice(&keys, &scans, 11), Some(expected));
            assert_eq!(
                numeric_choice(&keys, &scans, index),
                (index == 9).then_some(DialogChoice::Close)
            );
            keys.clear();
            scans.clear();
            assert_eq!(numeric_choice(&keys, &scans, 1), None);
        }
        let mut keypad = Input::default();
        keypad.press(KeyCode::Numpad0);
        assert_eq!(
            numeric_choice(&keypad, &Input::default(), 0),
            Some(DialogChoice::Close)
        );
    }

    #[test]
    fn shortcuts_allow_shift_but_leave_text_focus_and_modified_keys_alone() {
        let ctx = egui::Context::default();
        let _ = ctx.run(
            egui::RawInput {
                modifiers: egui::Modifiers::SHIFT,
                ..Default::default()
            },
            |ctx| {
                assert!(can_use_shortcuts(ctx, false));
                let chat = egui::Id::new("test_chat_focus");
                ctx.memory_mut(|mem| mem.request_focus(chat));
                assert!(!can_use_shortcuts(ctx, false));
                assert!(can_use_shortcuts(ctx, true));
                ctx.memory_mut(|mem| mem.surrender_focus(chat));
            },
        );
        let _ = ctx.run(
            egui::RawInput {
                modifiers: egui::Modifiers::CTRL,
                events: vec![egui::Event::WindowFocused(true)],
                ..Default::default()
            },
            |ctx| {
                assert!(!can_use_shortcuts(ctx, false));
            },
        );
    }

    #[test]
    fn marker_is_written_and_cleared_as_an_egui_temp_bool() {
        let ctx = egui::Context::default();
        for open in [true, false] {
            set_dialog_open(&ctx, open);
            assert_eq!(
                ctx.data(|data| data.get_temp::<bool>(egui::Id::new("rose_npc_conversation_open"))),
                Some(open)
            );
        }
    }
}
