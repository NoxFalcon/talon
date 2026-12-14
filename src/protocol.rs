/**
 * `noxfalcon.talon.v1` Protobuf 协议消息定义。
 */
#[cfg_attr(not(test), expect(dead_code))]
pub mod v1 {
    #![allow(clippy::all)]
    include!(concat!(env!("OUT_DIR"), "/noxfalcon.talon.v1.rs"));
}

#[cfg(test)]
mod tests {
    use super::v1::{Heartbeat, TalonFrame, talon_frame::Payload};
    use prost::Message;

    #[test]
    fn talon_frame_heartbeat_roundtrip() {
        let frame = TalonFrame {
            protocol_version: 1,
            id: "hb-1".to_string(),
            timestamp: 1_797_166_558,
            payload: Some(Payload::Heartbeat(Heartbeat {
                os: "windows".to_string(),
                arch: "x86_64".to_string(),
                agent_version: env!("CARGO_PKG_VERSION").to_string(),
            })),
        };

        let encoded = frame.encode_to_vec();
        let decoded = TalonFrame::decode(encoded.as_slice()).expect("should decode TalonFrame");
        assert_eq!(decoded, frame);
    }
}
