use crate::audio::{
    build_oss_audio_devices, parse_freebsd_mixer, parse_sndstat, plan_oss_audio_set,
};
use s2_spec::NamespacePath;
use serde_json::json;
use std::collections::BTreeMap;

const FREEBSD_SNDSTAT_FIXTURE: &str = "\
Installed devices:
pcm0: <Realtek ALC225 (Analog 2.0+HP)> (play) default
pcm1: <Intel GeminiLake (HDMI/DP 8ch)> (play)
pcm2: <USB Audio Codec> (play/rec)
pcm3: <USB Condenser Mic> (rec)
No devices installed from userspace.
";

const FREEBSD_MIXER_PCM0_FIXTURE: &str = "\
pcm0:mixer: <Realtek ALC225 (Analog 2.0+HP)> on hdaa0 (play) (default)
vol       = 0.85:0.85     pbk
pcm       = 1.00:1.00     pbk
speaker   = 0.75:0.75     pbk
";

const FREEBSD_MIXER_MUTED_FIXTURE: &str = "\
pcm2:mixer: <USB Audio Codec> on ua0 (play/rec)
vol       = 0.60:0.60     pbk mute
rec       = 0.40:0.40     rec src
";

#[test]
fn parses_sndstat_mixer_and_plans_oss_dry_run_mutations() {
    let pcm = parse_sndstat(FREEBSD_SNDSTAT_FIXTURE);
    assert_eq!(pcm.len(), 4);
    assert_eq!(pcm[0].unit, 0);
    assert_eq!(pcm[0].name, "Realtek ALC225 (Analog 2.0+HP)");
    assert!(pcm[0].has_play && !pcm[0].has_rec && pcm[0].is_default);
    assert!(pcm[2].has_play && pcm[2].has_rec);
    assert!(!pcm[3].has_play && pcm[3].has_rec);

    let m0 = parse_freebsd_mixer(FREEBSD_MIXER_PCM0_FIXTURE);
    assert!((m0.playback_volume - 0.85).abs() < 1e-6);
    assert!(!m0.playback_muted);

    let m2 = parse_freebsd_mixer(FREEBSD_MIXER_MUTED_FIXTURE);
    assert!((m2.playback_volume - 0.60).abs() < 1e-6);
    assert!(m2.playback_muted);
    assert!((m2.recording_volume - 0.40).abs() < 1e-6);

    let mut states = BTreeMap::new();
    states.insert(0, m0);
    states.insert(2, m2);
    let devices = build_oss_audio_devices(&pcm, Some(0), &states);
    // pcm0 (play), pcm1 (play), pcm2 (play + rec), pcm3 (rec) = 5 records
    assert_eq!(devices.len(), 5);
    assert_eq!(devices[0].id, "pcm0");
    assert!(devices[0].is_default);

    // Dry-run volume set -> `mixer -f /dev/mixer0 vol=0.50`
    let vol_path = NamespacePath::parse("audio.playback.volume").unwrap();
    let (vol_receipt, prog, args) =
        plan_oss_audio_set(&devices, &vol_path, &["0.5".into()]).unwrap();
    assert_eq!(prog, "mixer");
    assert_eq!(args, vec!["-f", "/dev/mixer0", "vol=0.50"]);
    assert_eq!(
        vol_receipt.native_action.as_deref(),
        Some("mixer -f /dev/mixer0 vol=0.50")
    );
    assert_eq!(vol_receipt.backend, "freebsd/oss-mixer");

    // Dry-run mute toggle -> `mixer -f /dev/mixer0 vol.mute=1`
    let mute_path = NamespacePath::parse("audio.playback.muted").unwrap();
    let (mute_receipt, _, mute_args) =
        plan_oss_audio_set(&devices, &mute_path, &["toggle".into()]).unwrap();
    assert_eq!(mute_args, vec!["-f", "/dev/mixer0", "vol.mute=1"]);
    assert_eq!(mute_receipt.current, Some(json!(true)));

    // Dry-run default playback switch -> `sysctl hw.snd.default_unit=1`
    let dev_path = NamespacePath::parse("audio.playback.default").unwrap();
    let (dev_receipt, dev_prog, dev_args) =
        plan_oss_audio_set(&devices, &dev_path, &["pcm1".into()]).unwrap();
    assert_eq!(dev_prog, "sysctl");
    assert_eq!(dev_args, vec!["hw.snd.default_unit=1"]);
    assert_eq!(
        dev_receipt.native_action.as_deref(),
        Some("sysctl hw.snd.default_unit=1")
    );

    // Keyed collection item dry-run -> `mixer -f /dev/mixer2 rec=0.75`
    let rec_item = NamespacePath::parse("recording/pcm2-rec.volume").unwrap();
    let (rec_receipt, rec_prog, rec_args) =
        plan_oss_audio_set(&devices, &rec_item, &["75%".into()]).unwrap();
    assert_eq!(rec_prog, "mixer");
    assert_eq!(rec_args, vec!["-f", "/dev/mixer2", "rec=0.75"]);
    assert_eq!(rec_receipt.current, Some(json!(0.75)));
}
