//! Domaine applicatif de Localux : appareils, capacités, états, commandes, pièces, scènes,
//! réveils, couvre-feux, extinction au départ, boutons et capteurs.
//!
//! Ce crate ne connaît ni Matter, ni IKEA, ni le réseau : il ne manipule que des
//! capacités abstraites. Les backends (voir `localux-matter`) traduisent ces
//! notions vers un protocole réel.

mod accessory;
mod alarm;
mod capability;
mod color;
mod command;
mod curfew;
mod device;
mod name;
mod presence;
mod room;
mod scene;
mod schedule;

pub use accessory::{
    AccessoryEvent, AccessorySnapshot, BindingError, ButtonAction, ButtonBinding, Press, Readings,
    validate_bindings,
};
pub use alarm::{AlarmDefinition, AlarmError, AlarmId, MAX_ALARM_MINUTES, Occurrence};
pub use capability::{Capabilities, KelvinRange};
pub use color::{ColorError, ColorXy};
pub use command::{
    CommandDelivery, CommandError, CommandPhase, LightCommand, MAX_TRANSITION_MS, Scope,
    StateRequest,
};
pub use curfew::{CURFEW_CATCH_UP, CurfewDefinition, CurfewError, CurfewId, MAX_CURFEW_ROOMS};
pub use device::{
    Availability, ColorMode, DeviceDescriptor, DeviceEvent, DeviceId, DeviceSnapshot, LightKind,
    LightState,
};
pub use name::{MAX_NAME_CHARS, NameError, normalize_name};
pub use presence::{
    MAX_PRESENCE_ROOMS, PRESENCE_DELAY_MIN, Presence, PresenceError, PresenceSettings,
    PresenceTracker, Sighting,
};
pub use room::{MAX_ROOM_DEVICES, Room, RoomError, RoomId, RoomRequest};
pub use scene::{
    DEFAULT_FADE_MS, Keyframe, MAX_KEYFRAMES, MAX_TRACKS, MIN_SEGMENT_MS, Plan, PlanPosition,
    PlanStep, SCENE_SCHEMA, SceneDefinition, SceneError, SceneId, Track,
};
