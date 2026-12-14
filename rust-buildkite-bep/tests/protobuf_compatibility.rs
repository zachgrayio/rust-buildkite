use prost::Message;
use rust_buildkite_bep::build_event_stream::{
    BuildEvent, BuildEventId, BuildStarted, build_event::Payload, build_event_id::Id,
};
use rust_buildkite_bep::tools::protos::{ExecLogEntry, exec_log_entry};

#[test]
fn existing_build_event_wire_data_keeps_payload_and_timestamp() {
    // BuildEvent.id.started (1/3), payload.started (5), command (5), timestamp (9).
    // Keep these bytes independent of the current generator/runtime.
    let wire = b"\x0a\x02\x1a\x00\x2a\x0c\x2a\x04test\x4a\x04\x08\x7b\x10\x2d";
    let expected = BuildEvent {
        id: Some(BuildEventId {
            id: Some(Id::Started(Default::default())),
        }),
        payload: Some(Payload::Started(BuildStarted {
            command: "test".into(),
            start_time: Some(prost_types::Timestamp {
                seconds: 123,
                nanos: 45,
            }),
            ..Default::default()
        })),
        ..Default::default()
    };

    let decoded = BuildEvent::decode(wire.as_slice()).unwrap();
    assert_eq!(decoded, expected);
    assert_eq!(
        BuildEvent::decode(decoded.encode_to_vec().as_slice()).unwrap(),
        expected
    );
}

#[test]
fn compact_execution_log_wire_data_keeps_file_ids_and_paths() {
    // Length-delimited ExecLogEntry: id (1) = 17, file (3), path (1).
    let wire = b"\x13\x08\x11\x1a\x0f\x0a\x0dsrc/input.txt";
    let expected = ExecLogEntry {
        id: 17,
        r#type: Some(exec_log_entry::Type::File(exec_log_entry::File {
            path: "src/input.txt".into(),
            digest: None,
        })),
    };

    let decoded = ExecLogEntry::decode_length_delimited(wire.as_slice()).unwrap();
    assert_eq!(decoded, expected);
    assert_eq!(
        decoded.encode_length_delimited_to_vec().as_slice(),
        wire.as_slice()
    );
}

#[test]
fn descriptor_output_keeps_all_generated_packages() {
    let descriptors = prost_types::FileDescriptorSet::decode(
        include_bytes!(concat!(env!("OUT_DIR"), "/proto_descriptor.bin")).as_slice(),
    )
    .unwrap();

    for package in [
        "build_event_stream",
        "command_line",
        "blaze",
        "blaze.invocation_policy",
        "blaze.strategy_policy",
        "devtools.build.lib.packages.metrics",
        "failure_details",
        "tools.protos",
        "options",
    ] {
        assert!(
            descriptors
                .file
                .iter()
                .any(|file| file.package.as_deref() == Some(package)),
            "missing generated package {package}"
        );
    }
}
