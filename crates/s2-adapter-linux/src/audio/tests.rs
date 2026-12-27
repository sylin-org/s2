use crate::LinuxAdapter;
use crate::audio::capture::{
    AudioCaptureTool, build_capture_command_args, decode_f32le_pcm_bytes,
    resolve_capture_target_name,
};
use crate::audio::devices::{
    PactlDefaults, find_audio_device, parse_pactl_devices, parse_pactl_info, parse_wpctl_status,
};
use crate::identity::InitSystem;
use crate::probe::LinuxNamespaceProbe;
use s2_engine::{MediaAdapter, RawAudioChunk, S2Error};
use s2_spec::AudioDirection;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use tokio::sync::broadcast;

const SAMPLE_PACTL_INFO: &str = "\
Server String: /run/user/1000/pulse/native
Server Name: PulseAudio (on PipeWire 1.2.7)
Default Sink: alsa_output.pci-0000_00_1f.3.analog-stereo
Default Source: alsa_input.usb-Shure_MV7-00.mono-fallback
";

const SAMPLE_PACTL_SINKS: &str = "\
Sink #47
\tState: RUNNING
\tName: alsa_output.pci-0000_00_1f.3.analog-stereo
\tDescription: Built-in Audio Analog Stereo
\tMute: no
\tVolume: front-left: 42598 /  65% / -11.22 dB,   front-right: 42598 /  65% / -11.22 dB
\tBase Volume: 65536 / 100% / 0.00 dB
\tActive Port: analog-output-lineout
\tPorts:
\t\tanalog-output-lineout: Line Out (priority: 9000, available)
\t\tanalog-output-headphones: Headphones (priority: 9900, not available)

Sink #52
\tState: SUSPENDED
\tName: alsa_output.pci-0000_01_00.1.hdmi-stereo
\tDescription: Built-in Audio Analog Stereo
\tMute: yes
\tVolume: front-left: 65536 / 100% / 0.00 dB,   front-right: 65536 / 100% / 0.00 dB
\tActive Port: hdmi-output-0
\tPorts:
\t\thdmi-output-0: HDMI / DisplayPort (priority: 5900, not available)
";

const SAMPLE_PACTL_SOURCES: &str = "\
Source #48
\tState: IDLE
\tName: alsa_output.pci-0000_00_1f.3.analog-stereo.monitor
\tDescription: Monitor of Built-in Audio Analog Stereo
\tMute: no
\tVolume: front-left: 65536 / 100% / 0.00 dB
\tMonitor of Sink: alsa_output.pci-0000_00_1f.3.analog-stereo

Source #55
\tState: RUNNING
\tName: alsa_input.usb-Shure_MV7-00.mono-fallback
\tDescription: Shure MV7 Mono
\tMute: no
\tVolume: mono: 49152 /  75% / -7.50 dB
\tMonitor of Sink: n/a
";

#[test]
fn pactl_parser_handles_slug_dedup_defaults_volume_mute_and_skips_monitors() {
    let defaults = parse_pactl_info(SAMPLE_PACTL_INFO);
    assert_eq!(
        defaults.default_sink,
        "alsa_output.pci-0000_00_1f.3.analog-stereo"
    );
    assert_eq!(
        defaults.default_source,
        "alsa_input.usb-Shure_MV7-00.mono-fallback"
    );

    let devices = parse_pactl_devices(SAMPLE_PACTL_SINKS, SAMPLE_PACTL_SOURCES, &defaults);
    assert_eq!(devices.len(), 3, "monitor source must be skipped");

    let sink1 = &devices[0];
    assert_eq!(sink1.id, "built-in-audio-analog-stereo");
    assert_eq!(sink1.direction, AudioDirection::Playback);
    assert!(sink1.is_default);
    assert!(sink1.connected);
    assert!((sink1.volume - 0.65).abs() < 1e-6);
    assert!(!sink1.muted);

    // Duplicate description gets deterministic `-2` suffix; unavailable active port => connected=false.
    let sink2 = &devices[1];
    assert_eq!(sink2.id, "built-in-audio-analog-stereo-2");
    assert_eq!(sink2.direction, AudioDirection::Playback);
    assert!(!sink2.is_default);
    assert!(!sink2.connected);
    assert!((sink2.volume - 1.0).abs() < 1e-6);
    assert!(sink2.muted);

    let mic = &devices[2];
    assert_eq!(mic.id, "shure-mv7-mono");
    assert_eq!(mic.direction, AudioDirection::Recording);
    assert!(mic.is_default);
    assert!(mic.connected);
    assert!((mic.volume - 0.75).abs() < 1e-6);
    assert!(!mic.muted);

    // Lookup by slug id, native_id, or human name.
    assert_eq!(
        find_audio_device(
            &devices,
            Some(AudioDirection::Playback),
            "built-in-audio-analog-stereo"
        )
        .unwrap()
        .native_id,
        sink1.native_id
    );
    assert_eq!(
        find_audio_device(
            &devices,
            Some(AudioDirection::Playback),
            "alsa_output.pci-0000_01_00.1.hdmi-stereo"
        )
        .unwrap()
        .id,
        "built-in-audio-analog-stereo-2"
    );
    assert_eq!(
        find_audio_device(&devices, Some(AudioDirection::Recording), "Shure MV7 Mono")
            .unwrap()
            .id,
        "shure-mv7-mono"
    );
}

#[test]
fn wpctl_status_parser_extracts_sinks_and_sources() {
    let sample = "\
PipeWire 'pipewire-0' [1.2.7]
Audio
 ├─ Devices:
 │      44. Built-in Audio
 ├─ Sinks:
 │  *   47. Built-in Audio Analog Stereo        [vol: 0.42]
 │      52. HDMI / DisplayPort                  [vol: 1.00 MUTED]
 ├─ Sources:
 │  *   55. Shure MV7 Mono                      [vol: 0.80]
 │      56. Monitor of Built-in Audio           [vol: 1.00]
Video
 ├─ Devices:
";
    let devs = parse_wpctl_status(sample);
    assert_eq!(devs.len(), 3);
    assert_eq!(devs[0].id, "built-in-audio-analog-stereo");
    assert_eq!(devs[0].native_id, "47");
    assert!(devs[0].is_default);
    assert!((devs[0].volume - 0.42).abs() < 1e-6);
    assert!(!devs[0].muted);

    assert_eq!(devs[1].id, "hdmi-displayport");
    assert!(!devs[1].is_default);
    assert!(devs[1].muted);

    assert_eq!(devs[2].id, "shure-mv7-mono");
    assert_eq!(devs[2].direction, AudioDirection::Recording);
    assert!(devs[2].is_default);
}

#[test]
fn pactl_parser_extracts_sample_spec_channel_layout_and_defaults() {
    let sinks = "\
Sink #10
\tState: RUNNING
\tName: alsa_output.pci-0000_00_1f.3.analog-stereo
\tDescription: Built-in Analog Stereo
\tSample Specification: float32le 2ch 48000Hz
\tChannel Map: front-left,front-right
\tMute: no
\tVolume: front-left: 65536 / 100% / 0.00 dB, front-right: 65536 / 100% / 0.00 dB

Sink #11
\tState: IDLE
\tName: alsa_output.pci-0000_01_00.1.hdmi-surround
\tDescription: HDMI Surround 5.1
\tSample Specification: s16le 6ch 48000Hz
\tChannel Map: front-left,front-right,front-center,lfe,rear-left,rear-right
\tMute: no
\tVolume: front-left: 65536 / 100% / 0.00 dB

Sink #12
\tState: SUSPENDED
\tName: alsa_output.usb-minimal.fallback
\tDescription: Minimal Fallback Sink
\tMute: no
\tVolume: front-left: 65536 / 100% / 0.00 dB
";
    let sources = "\
Source #20
\tState: RUNNING
\tName: alsa_input.usb-Shure_MV7-00.mono-fallback
\tDescription: Shure MV7
\tSample Specification: s16le 1ch 44100Hz
\tChannel Map: mono
\tMute: no
\tVolume: mono: 49152 / 75% / -7.50 dB
\tMonitor of Sink: n/a

Source #21
\tState: IDLE
\tName: alsa_input.pci-quad-array
\tDescription: Quad Mic Array
\tChannel Map: front-left,front-right,rear-left,rear-right
\tMute: no
\tVolume: front-left: 65536 / 100% / 0.00 dB
\tMonitor of Sink: n/a
";
    let defaults = PactlDefaults {
        default_sink: "alsa_output.pci-0000_00_1f.3.analog-stereo".into(),
        default_source: "alsa_input.usb-Shure_MV7-00.mono-fallback".into(),
    };

    let devs = parse_pactl_devices(sinks, sources, &defaults);
    assert_eq!(devs.len(), 5);

    // 2ch 48000Hz -> stereo
    assert_eq!(devs[0].id, "built-in-analog-stereo");
    assert_eq!(devs[0].channels, 2);
    assert_eq!(devs[0].layout, "stereo");
    assert_eq!(devs[0].sample_rate_hz, 48_000);

    // 6ch 48000Hz -> 5.1
    assert_eq!(devs[1].id, "hdmi-surround-5-1");
    assert_eq!(devs[1].channels, 6);
    assert_eq!(devs[1].layout, "5.1");
    assert_eq!(devs[1].sample_rate_hz, 48_000);

    // Absent Sample Specification & Channel Map -> sensible defaults 2 / stereo / 48000
    assert_eq!(devs[2].id, "minimal-fallback-sink");
    assert_eq!(devs[2].channels, 2);
    assert_eq!(devs[2].layout, "stereo");
    assert_eq!(devs[2].sample_rate_hz, 48_000);

    // 1ch 44100Hz -> mono
    assert_eq!(devs[3].id, "shure-mv7");
    assert_eq!(devs[3].direction, AudioDirection::Recording);
    assert_eq!(devs[3].channels, 1);
    assert_eq!(devs[3].layout, "mono");
    assert_eq!(devs[3].sample_rate_hz, 44_100);

    // Channel Map fallback when Sample Specification is absent -> 4ch / quad / 48000
    assert_eq!(devs[4].id, "quad-mic-array");
    assert_eq!(devs[4].channels, 4);
    assert_eq!(devs[4].layout, "quad");
    assert_eq!(devs[4].sample_rate_hz, 48_000);
}

#[test]
fn decode_f32le_pcm_bytes_handles_exact_samples_alignment_and_non_finite() {
    let input_samples: [f32; 5] = [0.0, 0.5, -0.75, 1.0, f32::NAN];
    let mut raw = Vec::new();
    for s in input_samples {
        raw.extend_from_slice(&s.to_le_bytes());
    }
    // Append 3 unaligned trailing bytes that must be ignored cleanly.
    raw.extend_from_slice(&[0xDE, 0xAD, 0xBE]);

    let decoded = decode_f32le_pcm_bytes(&raw);
    assert_eq!(decoded.len(), 5);
    assert_eq!(decoded[0], 0.0);
    assert!((decoded[1] - 0.5).abs() < 1e-6);
    assert!((decoded[2] + 0.75).abs() < 1e-6);
    assert!((decoded[3] - 1.0).abs() < 1e-6);
    assert_eq!(decoded[4], 0.0, "NaN must be sanitized to 0.0");

    // Infinity sanitization + empty slice check.
    let mut inf_bytes = Vec::new();
    inf_bytes.extend_from_slice(&f32::INFINITY.to_le_bytes());
    inf_bytes.extend_from_slice(&f32::NEG_INFINITY.to_le_bytes());
    assert_eq!(decode_f32le_pcm_bytes(&inf_bytes), vec![0.0, 0.0]);
    assert!(decode_f32le_pcm_bytes(&[0x01, 0x02]).is_empty());
}

#[test]
fn resolve_capture_target_name_and_command_builder() {
    // Playback appends `.monitor` and avoids double `.monitor.monitor`.
    assert_eq!(
        resolve_capture_target_name(
            "alsa_output.pci-0000_00_1f.3.analog-stereo",
            AudioDirection::Playback
        ),
        "alsa_output.pci-0000_00_1f.3.analog-stereo.monitor"
    );
    assert_eq!(
        resolve_capture_target_name(
            "alsa_output.pci-0000_00_1f.3.analog-stereo.monitor",
            AudioDirection::Playback
        ),
        "alsa_output.pci-0000_00_1f.3.analog-stereo.monitor"
    );
    // Recording preserves raw native_id without `.monitor`.
    assert_eq!(
        resolve_capture_target_name(
            "alsa_input.usb-Shure_MV7-00.mono-fallback",
            AudioDirection::Recording
        ),
        "alsa_input.usb-Shure_MV7-00.mono-fallback"
    );

    let (prog, args) = build_capture_command_args(
        AudioCaptureTool::Parec,
        "alsa_output.pci-0000_00_1f.3.analog-stereo",
        AudioDirection::Playback,
        48_000,
        6,
    );
    assert_eq!(prog, "parec");
    assert_eq!(
        args,
        vec![
            "--format=float32le",
            "--rate=48000",
            "--channels=6",
            "--latency-msec=20",
            "--device=alsa_output.pci-0000_00_1f.3.analog-stereo.monitor",
        ]
    );

    let (pw_prog, pw_args) = build_capture_command_args(
        AudioCaptureTool::PwRecord,
        "47",
        AudioDirection::Playback,
        48_000,
        2,
    );
    assert_eq!(pw_prog, "pw-record");
    assert_eq!(
        pw_args,
        vec![
            "--format=f32",
            "--rate=48000",
            "--channels=2",
            "--raw",
            "-P",
            "stream.capture.sink=true",
            "--target=47",
            "-",
        ]
    );
}

#[test]
fn headless_linux_adapter_returns_capability_unavailable_on_start_audio_capture() {
    let headless = LinuxAdapter::with_namespace_probe(
        InitSystem::Systemd,
        LinuxNamespaceProbe::headless_stone(),
    );
    let (tx, _rx) = broadcast::channel::<Arc<RawAudioChunk>>(4);
    let stop = Arc::new(AtomicBool::new(false));

    let err = headless
        .start_audio_capture(
            None,
            AudioDirection::Playback,
            tx.clone(),
            Arc::clone(&stop),
        )
        .unwrap_err();
    match err {
        S2Error::CapabilityUnavailable {
            namespace,
            reason,
            siblings,
            ..
        } => {
            assert_eq!(namespace, "system.audio.playback.spectrum");
            assert!(
                reason.contains("PipeWire") || reason.contains("PulseAudio"),
                "unexpected reason: {reason}"
            );
            assert!(
                siblings.iter().any(|s| s == "system.clock"),
                "expected top-level sibling hints on headless host, got {siblings:?}"
            );
        }
        other => panic!("expected CapabilityUnavailable, got {other:?}"),
    }

    let rec_err = headless
        .start_audio_capture(Some("shure-mv7"), AudioDirection::Recording, tx, stop)
        .unwrap_err();
    match rec_err {
        S2Error::CapabilityUnavailable { namespace, .. } => {
            assert_eq!(
                namespace,
                "system.audio.recording/shure-mv7.spectrum"
            );
        }
        other => panic!("expected CapabilityUnavailable, got {other:?}"),
    }
}

#[test]
fn recording_activity_excludes_monitors_and_preserves_unknown() {
    use super::recording_active;
    let outputs = "1 speakers.monitor module float32le 2ch 48000Hz RUNNING\n";
    assert_eq!(recording_active(outputs), Some(false));
    assert_eq!(recording_active("2 mic module s16le 1ch 48000Hz RUNNING"), Some(true));
    assert_eq!(recording_active("2 mic module s16le 1ch 48000Hz IDLE"), Some(false));
    assert_eq!(recording_active("2 mic"), None);
}
