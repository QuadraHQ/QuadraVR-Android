use anyhow::{Context, Result, bail};
use serde_json::{Map, Value as Json};

use crate::jni::heap::{Handle, Value};
use crate::jni::{record, string};

use super::{Call, Registry};

pub const LAUNCH_CALLBACK: &str = "org/quadrahq/ExperienceLaunchCallback";

pub fn register(registry: &mut Registry) {
    registry.insert("org/quadrahq/ExperienceLaunchCallback.run(Ljava/lang/String;)V", launch);
}

fn launch(call: &Call) -> Value {
    crate::window::launch_game(call.string_arg(0));
    Value::Void
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(i32)]
enum JoinRequestType {
    Infer = -1,
    Place = 0,
    FollowUser = 1,
    PrivateServer = 2,
    GameInstance = 3,
    PlayTogether = 6,
}

#[derive(Debug)]
pub struct JoinRequest {
    kind: JoinRequestType,
    place_id: i64,
    user_id: i64,
    conversation_id: i64,
    payload: Map<String, Json>,
}

fn optional_id(payload: &Map<String, Json>, key: &str) -> Result<i64> {
    match payload.get(key) {
        None | Some(Json::Null) => Ok(0),
        Some(value) => value
            .as_i64()
            .or_else(|| value.as_str()?.parse().ok())
            .filter(|id| *id >= 0)
            .with_context(|| format!("invalid {key} in game join request")),
    }
}

fn string_field<'a>(payload: &'a Map<String, Json>, key: &str) -> Result<&'a str> {
    match payload.get(key) {
        None | Some(Json::Null) => Ok(""),
        Some(value) => {
            value.as_str().with_context(|| format!("invalid {key} in game join request"))
        }
    }
}

impl JoinRequest {
    pub fn parse(payload: &str) -> Result<Self> {
        let payload: Map<String, Json> =
            serde_json::from_str(payload).context("invalid game join notification JSON")?;
        let place_id = optional_id(&payload, "placeId")?;
        let user_id = optional_id(&payload, "userId")?;
        let conversation_id = optional_id(&payload, "conversationId")?;
        let has_instance = !string_field(&payload, "gameInstanceId")?.is_empty();
        let has_access_code = !string_field(&payload, "accessCode")?.is_empty();
        let has_link_code = !string_field(&payload, "linkCode")?.is_empty();
        let has_reserved_code = !string_field(&payload, "reservedServerAccessCode")?.is_empty();
        let kind = match (
            place_id > 0,
            user_id > 0,
            has_instance,
            has_access_code || has_link_code,
            has_reserved_code,
            conversation_id > 0,
        ) {
            (_, true, false, false, false, false) => JoinRequestType::FollowUser,
            (true, false, true, false, false, false) => JoinRequestType::GameInstance,
            (true, false, false, true, false, false) => JoinRequestType::PrivateServer,
            (true, false, _, false, true, false) => JoinRequestType::Infer,
            (true, false, false, false, false, true) => JoinRequestType::PlayTogether,
            (true, false, false, false, false, false) => JoinRequestType::Place,
            _ => bail!("missing or ambiguous game join target"),
        };
        Ok(Self { kind, place_id, user_id, conversation_id, payload })
    }

    pub fn start_game_params(
        &self,
        surface: Handle,
        platform_params: Handle,
        device_params: Handle,
        user: &crate::account::SessionUser,
    ) -> Result<Handle> {
        let iso_context = if self.payload.contains_key("isoContext") {
            string_field(&self.payload, "isoContext")?
        } else {
            string_field(&self.payload, "isolationContext")?
        };
        let mut fields = vec![
            ("joinRequestType", Value::Int(self.kind as i32)),
            ("placeId", Value::Long(self.place_id)),
            ("userId", Value::Long(self.user_id)),
            ("conversationId", Value::Long(self.conversation_id)),
            ("referredByPlayerId", Value::Long(optional_id(&self.payload, "referredByPlayerId")?)),
            ("platformParams", Value::Object(platform_params)),
            ("deviceParams", Value::Object(device_params)),
            ("surface", Value::Object(surface)),
            ("username", Value::Object(string(&user.username))),
            ("isUnder13", Value::Boolean(user.is_under_13)),
            ("vrContext", Value::Object(if crate::vr_device::active() { crate::vr_device::activity() } else { 0 })),
            ("isoContext", Value::Object(string(iso_context))),
            ("gameId", Value::Object(string(string_field(&self.payload, "gameInstanceId")?))),
        ];
        for key in [
            "accessCode",
            "linkCode",
            "launchData",
            "joinAttemptId",
            "joinAttemptOrigin",
            "referralPage",
            "callId",
            "gameJoinContext",
            "eventId",
            "reservedServerAccessCode",
            "gameIdToExclude",
        ] {
            fields.push((key, Value::Object(string(string_field(&self.payload, key)?))));
        }
        Ok(record("com/roblox/engine/jni/autovalue/AutoValue_StartGameParams", &fields))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::jni::classes::invoke;
    use crate::jni::heap::with_heap;

    #[test]
    fn classifies_join_targets() {
        for (payload, kind) in [
            (r#"{"placeId":"42"}"#, JoinRequestType::Place),
            (r#"{"userId":42}"#, JoinRequestType::FollowUser),
            (r#"{"placeId":42,"gameInstanceId":"job"}"#, JoinRequestType::GameInstance),
            (r#"{"placeId":42,"linkCode":"link"}"#, JoinRequestType::PrivateServer),
            (r#"{"placeId":42,"reservedServerAccessCode":"code"}"#, JoinRequestType::Infer),
            (r#"{"placeId":42,"conversationId":"55"}"#, JoinRequestType::PlayTogether),
        ] {
            assert_eq!(JoinRequest::parse(payload).unwrap().kind, kind);
        }
    }

    #[test]
    fn rejects_invalid_or_conflicting_targets() {
        for payload in [
            "[]",
            r#"{"placeId":"invalid"}"#,
            r#"{"placeId":0}"#,
            r#"{"gameInstanceId":"job"}"#,
            r#"{"placeId":42,"userId":43,"gameInstanceId":"job"}"#,
        ] {
            assert!(JoinRequest::parse(payload).is_err());
        }
    }

    #[test]
    fn supplies_game_params_to_jni_accessors() {
        let request = JoinRequest::parse(
            r#"{"placeId":9007199254740993,"gameInstanceId":"job","launchData":"data"}"#,
        )
        .unwrap();
        let surface = record("android/view/Surface", &[]);
        let platform = record("com/roblox/engine/jni/model/PlatformParams", &[]);
        let device = record("com/roblox/engine/jni/model/DeviceParams", &[]);
        let user = crate::account::SessionUser {
            username: "player".to_owned(),
            is_under_13: true,
            ..Default::default()
        };
        let params = request.start_game_params(surface, platform, device, &user).unwrap();
        let get = |name, descriptor| {
            invoke(
                params,
                "com/roblox/engine/jni/autovalue/StartGameParams",
                name,
                descriptor,
                &[],
                false,
            )
        };
        assert_eq!(get("placeId", "()J").as_i64(), 9007199254740993);
        assert_eq!(get("joinRequestType", "()I").as_i64(), 3);
        assert!(get("isUnder13", "()Z").as_bool());
        assert_eq!(get("surface", "()Landroid/view/Surface;").as_handle(), surface);
        assert_eq!(
            get("platformParams", "()Lcom/roblox/engine/jni/model/PlatformParams;").as_handle(),
            platform
        );
        assert_eq!(
            get("deviceParams", "()Lcom/roblox/engine/jni/model/DeviceParams;").as_handle(),
            device
        );
        let data = get("launchData", "()Ljava/lang/String;").as_handle();
        assert_eq!(with_heap(|heap| heap.string_text(data)).as_deref(), Some("data"));
    }
}
