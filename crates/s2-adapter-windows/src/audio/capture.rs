use super::*;

/// Shared-mode WASAPI ring buffer duration in 100ns `REFERENCE_TIME` units (50 ms).
const WASAPI_BUFFER_DURATION_HNS: i64 = 500_000;
/// Idle loopback silence emit threshold so spectrum visualizers smoothly decay to `0.0`.
const LOOPBACK_SILENCE_THRESHOLD: Duration = Duration::from_millis(35);
/// Idle poll sleep interval between WASAPI packet drains (~0% idle CPU).
const CAPTURE_POLL_SLEEP: Duration = Duration::from_millis(8);
/// Number of zero frames emitted in a synthetic silence chunk when loopback is idle.
const SILENCE_CHUNK_FRAMES: usize = 512;

fn resolve_capture_endpoint(
    device_key: Option<&str>,
    direction: AudioDirection,
) -> Result<(String, String), S2Error> {
    let trimmed_key = device_key.map(str::trim).filter(|s| !s.is_empty());
    let devices = collect_audio_devices()?;

    if let Some(key) = trimmed_key {
        let domain = match direction {
            AudioDirection::Playback => "system.audio.playback",
            AudioDirection::Recording => "system.audio.recording",
        };
        let target =
            find_device(&devices, Some(direction), key).ok_or_else(|| S2Error::NotFound {
                domain: domain.to_owned(),
                id: key.to_owned(),
            })?;
        return Ok((target.id.clone(), target.native_id.clone()));
    }

    if let Some(default_dev) = devices
        .iter()
        .find(|d| d.direction == direction && d.is_default)
    {
        return Ok((default_dev.id.clone(), default_dev.native_id.clone()));
    }

    // Direct WASAPI fallback for the default console endpoint.
    let _com = ComGuard::init()?;
    let enumerator = create_enumerator()?;
    let flow = match direction {
        AudioDirection::Playback => eRender,
        AudioDirection::Recording => eCapture,
    };
    // SAFETY: `enumerator` is valid under active COM.
    let dev = unsafe { enumerator.GetDefaultAudioEndpoint(flow, eConsole) }.map_err(|e| {
        wasapi_open_error(
            e.code(),
            format!(
                "no active default {} audio endpoint found: {e}",
                direction.as_str()
            ),
        )
    })?;
    let native_id = read_device_id(&dev)?;
    let friendly = read_device_friendly_name(&dev).unwrap_or_else(|| native_id.clone());
    Ok((slugify_device_name(&friendly), native_id))
}

fn init_wasapi_capture_client(
    native_id: &str,
    direction: AudioDirection,
) -> Result<
    (
        IAudioClient,
        IAudioCaptureClient,
        u8,
        u32,
        WasapiSampleFormat,
    ),
    S2Error,
> {
    let enumerator = create_enumerator()?;
    let wide_id = to_wide(native_id);
    // SAFETY: `wide_id` is NUL-terminated UTF-16; `enumerator` is valid under active COM.
    let dev = unsafe { enumerator.GetDevice(PCWSTR(wide_id.as_ptr())) }.map_err(|e| {
        wasapi_open_error(
            e.code(),
            format!("IMMDeviceEnumerator::GetDevice(`{native_id}`): {e}"),
        )
    })?;

    // SAFETY: `dev` is a valid `IMMDevice`.
    let audio_client: IAudioClient = unsafe { dev.Activate(CLSCTX_ALL, None) }.map_err(|e| {
        wasapi_open_error(
            e.code(),
            format!("IMMDevice::Activate(IAudioClient) for `{native_id}`: {e}"),
        )
    })?;

    // SAFETY: `GetMixFormat` allocates a `WAVEFORMATEX` freed on drop by `OwnedWaveFormat`.
    let raw_fmt = unsafe { audio_client.GetMixFormat() }.map_err(|e| {
        wasapi_open_error(
            e.code(),
            format!("IAudioClient::GetMixFormat for `{native_id}`: {e}"),
        )
    })?;
    let owned_fmt = OwnedWaveFormat(raw_fmt);
    let (channels, sample_rate_hz, _block_align, sample_format) =
        parse_waveformat_ex(owned_fmt.as_ptr())?;

    let stream_flags = match direction {
        AudioDirection::Playback => AUDCLNT_STREAMFLAGS_LOOPBACK,
        AudioDirection::Recording => 0,
    };

    // SAFETY: `owned_fmt.as_ptr()` stays valid for the duration of `Initialize`.
    unsafe {
        audio_client.Initialize(
            AUDCLNT_SHAREMODE_SHARED,
            stream_flags,
            WASAPI_BUFFER_DURATION_HNS,
            0,
            owned_fmt.as_ptr(),
            None,
        )
    }
    .map_err(|e| {
        wasapi_open_error(
            e.code(),
            format!(
                "IAudioClient::Initialize(shared, flags=0x{stream_flags:x}) for `{native_id}`: {e}"
            ),
        )
    })?;
    drop(owned_fmt);

    // SAFETY: `audio_client` is initialized; `GetService` resolves `IAudioCaptureClient`.
    let capture_client: IAudioCaptureClient =
        unsafe { audio_client.GetService() }.map_err(|e| {
            wasapi_open_error(
                e.code(),
                format!("IAudioClient::GetService(IAudioCaptureClient) for `{native_id}`: {e}"),
            )
        })?;

    // SAFETY: `audio_client` is initialized and ready to stream.
    unsafe { audio_client.Start() }.map_err(|e| {
        wasapi_open_error(
            e.code(),
            format!("IAudioClient::Start for `{native_id}`: {e}"),
        )
    })?;

    Ok((
        audio_client,
        capture_client,
        channels,
        sample_rate_hz,
        sample_format,
    ))
}

fn wasapi_open_error(code: HRESULT, message: String) -> S2Error {
    if is_wasapi_device_invalidated(code) {
        S2Error::AudioInterrupted(message)
    } else {
        S2Error::Adapter(message)
    }
}

/// Returns `true` when a WASAPI HRESULT signals endpoint invalidation or audio engine
/// disconnect (e.g. Bluetooth headset disconnect or audio service restart), requiring the
/// capture thread to exit cleanly so `AudioTapHub` can re-attach to the active endpoint.
pub(crate) fn is_wasapi_device_invalidated(hr: HRESULT) -> bool {
    matches!(
        hr,
        AUDCLNT_E_DEVICE_INVALIDATED
            | AUDCLNT_E_SERVICE_NOT_RUNNING
            | AUDCLNT_E_RESOURCES_INVALIDATED
            | AUDCLNT_E_ENDPOINT_CREATE_FAILED
    )
}

pub fn start_audio_capture(
    device_key: Option<&str>,
    direction: AudioDirection,
    tx: broadcast::Sender<Arc<RawAudioChunk>>,
    stop: Arc<AtomicBool>,
) -> Result<(AudioCaptureInfo, JoinHandle<()>), S2Error> {
    let (device_id, native_id) = resolve_capture_endpoint(device_key, direction)?;
    let (ready_tx, ready_rx) =
        std::sync::mpsc::sync_channel::<Result<AudioCaptureInfo, S2Error>>(1);

    let join_handle = std::thread::Builder::new()
        .name("s2-wasapi-tap".into())
        .spawn(move || {
            // Declare `_com` FIRST so all COM interfaces drop before `CoUninitialize`.
            let _com = match ComGuard::init() {
                Ok(guard) => guard,
                Err(err) => {
                    let _ = ready_tx.send(Err(err));
                    return;
                }
            };

            let (audio_client, capture_client, channels, sample_rate_hz, sample_format) =
                match init_wasapi_capture_client(&native_id, direction) {
                    Ok(tuple) => tuple,
                    Err(err) => {
                        let _ = ready_tx.send(Err(err));
                        return;
                    }
                };

            let info = AudioCaptureInfo {
                device_id: device_id.clone(),
                sample_rate_hz,
                native_channels: channels,
            };
            if ready_tx.send(Ok(info)).is_err() {
                // Caller disappeared before handshake completed.
                let _ = unsafe { audio_client.Stop() };
                return;
            }

            let channels_usize = usize::from(channels);
            let mut last_packet_at = Instant::now();

            'capture: while !stop.load(Ordering::Relaxed) {
                let mut drained_any = false;

                loop {
                    if stop.load(Ordering::Relaxed) {
                        break 'capture;
                    }

                    // SAFETY: `capture_client` is active under initialized COM.
                    let packet_frames = match unsafe { capture_client.GetNextPacketSize() } {
                        Ok(n) => n,
                        Err(err) => {
                            // `AUDCLNT_E_DEVICE_INVALIDATED` or any fatal WASAPI stream
                            // disconnect: exit cleanly and drop `tx` so `AudioTapHub` sees
                            // `gen_rx` closed while `!hub_stop` and re-attaches seamlessly.
                            let _ = is_wasapi_device_invalidated(err.code());
                            break 'capture;
                        }
                    };
                    if packet_frames == 0 {
                        break;
                    }

                    let mut data_ptr: *mut u8 = std::ptr::null_mut();
                    let mut num_frames_available: u32 = 0;
                    let mut flags: u32 = 0;
                    // SAFETY: Stack-allocated out pointers; `capture_client` is valid.
                    if let Err(err) = unsafe {
                        capture_client.GetBuffer(
                            &mut data_ptr,
                            &mut num_frames_available,
                            &mut flags,
                            None,
                            None,
                        )
                    } {
                        let _ = is_wasapi_device_invalidated(err.code());
                        break 'capture;
                    }

                    if num_frames_available == 0 {
                        // `AUDCLNT_S_BUFFER_EMPTY`: no locked buffer to release; yield to
                        // outer sleep so we never busy-spin on transient empty reads.
                        break;
                    }

                    let frames = num_frames_available as usize;
                    let is_silent =
                        (flags & (AUDCLNT_BUFFERFLAGS_SILENT.0 as u32)) != 0 || data_ptr.is_null();
                    let samples = if is_silent {
                        decode_wasapi_buffer(&[], frames, channels_usize, sample_format, true)
                    } else {
                        let byte_len = frames
                            .saturating_mul(channels_usize)
                            .saturating_mul(sample_format.bytes_per_sample());
                        // SAFETY: `GetBuffer` guarantees `data_ptr` is readable for
                        // `frames * nBlockAlign >= byte_len` bytes until `ReleaseBuffer`.
                        let raw_bytes = unsafe { std::slice::from_raw_parts(data_ptr, byte_len) };
                        decode_wasapi_buffer(
                            raw_bytes,
                            frames,
                            channels_usize,
                            sample_format,
                            false,
                        )
                    };

                    // SAFETY: Must release every non-empty buffer acquired by `GetBuffer`.
                    if let Err(err) = unsafe { capture_client.ReleaseBuffer(num_frames_available) }
                    {
                        let _ = is_wasapi_device_invalidated(err.code());
                        break 'capture;
                    }

                    if !samples.is_empty() {
                        drained_any = true;
                        last_packet_at = Instant::now();
                        let _ = tx.send(Arc::new(RawAudioChunk {
                            device_id: device_id.clone(),
                            sample_rate_hz,
                            native_channels: channels,
                            samples,
                        }));
                    }
                }

                if !drained_any && last_packet_at.elapsed() >= LOOPBACK_SILENCE_THRESHOLD {
                    last_packet_at = Instant::now();
                    let _ = tx.send(Arc::new(RawAudioChunk {
                        device_id: device_id.clone(),
                        sample_rate_hz,
                        native_channels: channels,
                        samples: vec![0.0_f32; SILENCE_CHUNK_FRAMES * channels_usize],
                    }));
                }

                std::thread::sleep(CAPTURE_POLL_SLEEP);
            }

            // SAFETY: Cleanly halt the WASAPI client before dropping COM interfaces.
            let _ = unsafe { audio_client.Stop() };
        })
        .map_err(|e| S2Error::Adapter(format!("failed to spawn s2-wasapi-tap thread: {e}")))?;

    match ready_rx.recv() {
        Ok(Ok(info)) => Ok((info, join_handle)),
        Ok(Err(err)) => {
            let _ = join_handle.join();
            Err(err)
        }
        Err(_) => {
            let _ = join_handle.join();
            Err(S2Error::Adapter(
                "s2-wasapi-tap thread terminated before completing initialization".into(),
            ))
        }
    }
}
