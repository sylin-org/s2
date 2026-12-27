use super::*;

impl S2Engine {
    pub(super) fn read_desktop(&self, read: Read<'_>) -> Result<S2Response, S2Error> {
        let Read {
            path,
            node,
            q,
            details,
            mime,
            capture,
            out,
            ..
        } = read;
        let name = node.path;
        match name {
            "system.media.pipeline.inventory" => rows(
                self.caller_ring, path, &self.media_inventory(), q, details,
            ),
            "system.audio.inventory" => {
                let mut d = self.adapter.namespace_audio_devices()?;
                for item in &mut d {
                    item.id = format!("{}:{}", item.direction.as_str(), item.id);
                }
                rows(self.caller_ring, path, &d, q, details)
            }
            "system.display.primary" | "system.display.width" | "system.display.height" => {
                let d = self.adapter.namespace_display_monitors()?;
                let m = if let Some(k) = &path.item_key {
                    Some(d.iter().find(|v| &v.id == k).ok_or_else(|| missing(path))?)
                } else {
                    let mut primary = d.iter().filter(|v| v.primary);
                    primary.next().filter(|_| primary.next().is_none())
                };
                value(
                    path,
                    match name {
                        "system.display.primary" => json!(m.map(|m| &m.id)),
                        "system.display.width" => json!(m.map(|m| m.width)),
                        _ => json!(m.map(|m| m.height)),
                    },
                )
            }
            "system.clock.ntp" => {
                let mut fields = json!({});
                for k in ["synced", "server"] {
                    let child = provider(&format!("{name}.{k}"))?;
                    let r = self.adapter.namespace_get(&child, None)?;
                    fields[k] = json!(r.value)["value"].clone();
                }
                value(path, fields)
            }

            _ if name.starts_with(PLAY) || name.starts_with(REC) => self.audio_read(
                path,
                if name.starts_with(PLAY) { PLAY } else { REC },
                q,
                details,
            ),
            "system.display.capture" | "system.display.preview" => self.execute_display_capture(
                path,
                path.item_key.as_deref(),
                name.ends_with(".preview"),
                capture,
                out,
            ),
            "system.console.screen" => {
                self.execute_console_read(path, path.item_key.as_deref(), mime, out)
            }
            "system.clipboard" if mime.is_none() => value(
                path,
                json!({"formats":self.adapter.namespace_clipboard_mimes()?}),
            ),
            "system.clipboard.content" => self
                .adapter
                .namespace_get(&provider("system.clipboard")?, mime)
                .map(S2Response::NamespaceRead)
                .map(|r| retag(r, path)),
            "system.clipboard.formats" => rows(
                self.caller_ring,
                path,
                &self.adapter.namespace_clipboard_mimes()?,
                q,
                details,
            ),
            "system.display.inventory" => rows(
                self.caller_ring,
                path,
                &self.adapter.namespace_display_monitors()?,
                q,
                details,
            ),
            "system.console.inventory" => rows(
                self.caller_ring,
                path,
                &self.adapter.namespace_console_vts()?,
                q,
                details,
            ),

            _ => self
                .adapter
                .namespace_get(path, mime)
                .map(S2Response::NamespaceRead)
                .map_err(|e| self.enrich_capability_unavailable(e)),
        }
    }
    pub(crate) fn media_inventory(&self) -> Vec<s2_spec::context::desktop::MediaPipelineRecord> {
        #[cfg(feature = "media")]
        {
            self.media_pipeline_hub.inventory(|target| self.authorize_media_target(target).is_ok())
        }
        #[cfg(not(feature = "media"))]
        Vec::new()
    }

    pub(crate) fn audio_inventory(
        &self,
        path: &str,
    ) -> Result<Vec<s2_spec::AudioDeviceRecord>, S2Error> {
        let mut rows = self
            .adapter
            .namespace_audio_devices()
            .map_err(|e| self.enrich_capability_unavailable(e))?;
        match path {
            "system.audio.playback.inventory" => {
                rows.retain(|d| d.direction == AudioDirection::Playback)
            }
            "system.audio.recording.inventory" => {
                rows.retain(|d| d.direction == AudioDirection::Recording)
            }
            _ => {}
        }
        Ok(rows)
    }
    fn audio_read(
        &self,
        path: &NamespacePath,
        root: &str,
        q: Option<WireQuery>,
        details: bool,
    ) -> Result<S2Response, S2Error> {
        if path.canonical == "system.audio.recording.active" && path.item_key.is_none() {
            return value(path, json!(self.adapter.recording_active()));
        }
        let dir = if root == PLAY {
            AudioDirection::Playback
        } else {
            AudioDirection::Recording
        };
        let devices: Vec<_> = self
            .adapter
            .namespace_audio_devices()?
            .into_iter()
            .filter(|r| r.direction == dir)
            .collect();
        if let Some(id) = &path.item_key {
            let mut selected = devices.iter().filter(|d| d.id == *id);
            let item = selected
                .next()
                .filter(|_| selected.next().is_none())
                .ok_or_else(|| missing(path))?;
            let mut v = json!(item);
            v["active"] = Value::Null;
            return leaf(path, root, v);
        }
        if path.canonical.ends_with(".inventory") {
            return rows(self.caller_ring, path, &devices, q, details);
        }
        let summary = Endpoint::summary(&devices);
        if q.is_some() {
            return rows(self.caller_ring, path, &[summary], q, details);
        }
        let mut v = json!(summary);
        v["inventory"] = json!(devices);
        v["complete"] = json!(true);
        leaf(path, root, v)
    }
    pub(crate) fn execute_console_read(
        &self,
        path: &NamespacePath,
        vt_key: Option<&str>,
        mime_hint: Option<&str>,
        output_format: Option<S2OutputFormat>,
    ) -> Result<S2Response, S2Error> {
        let screen = self
            .adapter
            .namespace_console_screen(vt_key)
            .map_err(|e| self.enrich_capability_unavailable(e))?;

        let backend = self
            .adapter
            .namespace_capabilities()
            .into_iter()
            .find(|d| d.namespace == "system.console.screen")
            .map(|d| d.backend)
            .unwrap_or_else(|| self.adapter.info().adapter_id);

        let norm_hint =
            mime_hint.map(|m| m.split(';').next().unwrap_or(m).trim().to_ascii_lowercase());

        let value = if output_format == Some(S2OutputFormat::ImagePng)
            || norm_hint.as_deref() == Some("image/png")
        {
            #[cfg(not(feature = "media"))]
            return Err(S2Error::Adapter(
                "Console PNG requires the media feature".into(),
            ));
            #[cfg(feature = "media")]
            {
                let (w, h, rgb) = s2_spec::rasterize_console_rgb(&screen);
                let png = crate::display::encode_png_deflate_rgb(w, h, &rgb);
                let bytes = png.len() as u64;
                NamespaceValue::Blob {
                    mime: "image/png".into(),
                    bytes,
                    text: None,
                    preview: format!(
                        "console {} ({}x{} cells -> {}x{} px PNG)",
                        screen.id, screen.cols, screen.rows, w, h
                    ),
                    raw_bytes: png,
                }
            }
        } else if output_format == Some(S2OutputFormat::TextAnsi)
            || norm_hint.as_deref() == Some("text/x-ansi")
        {
            let ansi = screen.ansi_text();
            let raw_bytes = ansi.as_bytes().to_vec();
            let bytes = raw_bytes.len() as u64;
            let preview = ansi.lines().next().unwrap_or("").to_owned();
            NamespaceValue::Blob {
                mime: "text/x-ansi; charset=utf-8".into(),
                bytes,
                text: Some(ansi),
                preview,
                raw_bytes,
            }
        } else if output_format == Some(S2OutputFormat::TextPlain)
            || norm_hint.as_deref() == Some("text/plain")
        {
            let plain = screen.plain_text();
            let raw_bytes = plain.as_bytes().to_vec();
            let bytes = raw_bytes.len() as u64;
            let preview = plain.lines().next().unwrap_or("").to_owned();
            NamespaceValue::Blob {
                mime: "text/plain; charset=utf-8".into(),
                bytes,
                text: Some(plain),
                preview,
                raw_bytes,
            }
        } else {
            NamespaceValue::ConsoleScreen(screen)
        };

        Ok(S2Response::NamespaceRead(NamespaceReadReport {
            namespace: path.canonical.clone(),
            kind: NamespaceKind::Property,
            access: NamespaceAccess::Ro,
            sensitivity: NamespaceSensitivity::Secret,
            backend,
            value,
        }))
    }

    #[cfg(not(feature = "media"))]
    pub(crate) fn execute_display_capture(
        &self,
        path: &NamespacePath,
        _: Option<&str>,
        _: bool,
        _: Option<DisplayCaptureOptions>,
        _: Option<S2OutputFormat>,
    ) -> Result<S2Response, S2Error> {
        Err(S2Error::CapabilityUnavailable {
            namespace: path.canonical.clone(),
            host: self.host_label(),
            reason: "Display capture requires the media feature".into(),
            siblings: Vec::new(),
        })
    }

    #[cfg(feature = "media")]
    pub(crate) fn execute_display_capture(
        &self,
        path: &NamespacePath,
        monitor_key: Option<&str>,
        is_preview: bool,
        capture_opts: Option<DisplayCaptureOptions>,
        output_format: Option<S2OutputFormat>,
    ) -> Result<S2Response, S2Error> {
        let mut opts = capture_opts.unwrap_or_else(|| {
            if is_preview {
                DisplayCaptureOptions::preview()
            } else {
                DisplayCaptureOptions::default()
            }
        });
        if let Some(w) = opts.width {
            opts.width = Some(DisplayCaptureOptions::validate_width(w).map_err(|message| {
                S2Error::Parse {
                    message,
                    hint: "Specify width between 32 and 3840 pixels (e.g. `width=320`).".into(),
                }
            })?);
        }

        let raw = self
            .adapter
            .capture_display_screenshot(monitor_key, opts)
            .map_err(|e| self.enrich_capability_unavailable(e))?;

        let (w, h, rgb) = match opts.width {
            Some(target_w) if raw.width > target_w => {
                display::resize_rgb_aspect(&raw.rgb, raw.width, raw.height, target_w)
            }
            _ => (raw.width, raw.height, raw.rgb),
        };
        let sized = RawDisplayImage {
            monitor_id: raw.monitor_id,
            width: w,
            height: h,
            native_width: raw.native_width,
            native_height: raw.native_height,
            rgb,
        };

        let prefer_jpeg = output_format.is_some_and(S2OutputFormat::prefers_jpeg);
        let encode_opts = DisplayCaptureOptions {
            width: None,
            mode: opts.mode,
            compression: opts.compression,
        };
        let encoded = display::encode_display_with_ladder(
            self.adapter.as_ref(),
            &sized,
            encode_opts,
            prefer_jpeg,
        );

        let len = encoded.bytes.len();
        let mode = opts.mode.as_str();
        let backend = self
            .adapter
            .namespace_capabilities()
            .into_iter()
            .find(|d| d.namespace == "system.display.capture")
            .map(|d| d.backend)
            .unwrap_or_else(|| self.adapter.info().adapter_id);

        Ok(S2Response::NamespaceRead(NamespaceReadReport {
            namespace: path.canonical.clone(),
            kind: NamespaceKind::Property,
            access: NamespaceAccess::Ro,
            sensitivity: NamespaceSensitivity::Secret,
            backend,
            value: NamespaceValue::Blob {
                mime: encoded.mime.clone(),
                bytes: len as u64,
                text: None,
                preview: format!(
                    "{} {w}x{h} ({mode}, {len} B, {})",
                    encoded.mime, encoded.encoder
                ),
                raw_bytes: encoded.bytes,
            },
        }))
    }
    pub(crate) fn write_control(
        &self,
        path: &NamespacePath,
        args: &[String],
        blob: Option<(&str, &[u8])>,
        dry: bool,
    ) -> Result<S2Response, S2Error> {
        let n = Catalog::resolve(path).ok_or_else(|| missing(path))?;
        let mut target = path.clone();
        let mut bound = None;
        if n.path.starts_with(REC) || n.path.starts_with(PLAY) {
            let input = n.path.starts_with(REC);
            let direction = if input {
                AudioDirection::Recording
            } else {
                AudioDirection::Playback
            };
            let devices: Vec<_> = self
                .adapter
                .namespace_audio_devices()?
                .into_iter()
                .filter(|r| r.direction == direction)
                .collect();
            let is_default = n.path.ends_with(".default");
            let selected = if is_default {
                args.first().cloned()
            } else {
                path.item_key
                    .clone()
                    .or_else(|| Endpoint::summary(&devices).default)
            };
            let key = selected.ok_or_else(|| err(path, "No unambiguous endpoint"))?;
            if is_default {
                self.validate_namespace_ref_arg(path, args)?;
            }
            if devices.iter().filter(|r| r.id == key).count() != 1 {
                return Err(err(path, "Endpoint absent or ambiguous in this direction"));
            }
            if !is_default {
                bound = Some(key.clone());
                let role = direction.as_str();
                let member = n.path.rsplit('.').next().unwrap();
                target = provider(&format!("system.audio.{role}[{key}].{member}"))?;
            }
        }
        if path.canonical == "system.clipboard.content" {
            target = provider("system.clipboard")?;
        }
        self.validate_namespace_ref_arg(&target, args)?;
        self.adapter
            .namespace_set(&target, args, blob, dry)
            .map(|mut r| {
                if let Some(id) = bound {
                    r.message = format!("Endpoint {id}. {}", r.message);
                }
                retag(S2Response::NamespaceReceipt(r), path)
            })
    }
    pub(crate) fn validate_namespace_ref_arg(
        &self,
        path: &NamespacePath,
        args: &[String],
    ) -> Result<(), S2Error> {
        let Some(target_id) = args.first() else {
            return Ok(());
        };
        let ref_collection: Option<String> = self
            .adapter
            .namespace_capabilities()
            .into_iter()
            .find(|d| d.namespace.eq_ignore_ascii_case(&path.canonical))
            .and_then(|d| {
                d.value_type
                    .strip_prefix("ref(")
                    .and_then(|s| s.strip_suffix(')'))
                    .map(ToOwned::to_owned)
            });
        let Some(collection) = ref_collection else {
            return Ok(());
        };

        if matches!(
            collection.as_str(),
            "system.audio.inventory"
                | "system.audio.playback.inventory"
                | "system.audio.recording.inventory"
        ) && let Ok(devices) = self.adapter.namespace_audio_devices()
        {
            let matching_dir: Vec<_> = devices
                .into_iter()
                .filter(|d| match collection.as_str() {
                    "system.audio.playback.inventory" => d.direction == AudioDirection::Playback,
                    "system.audio.recording.inventory" => d.direction == AudioDirection::Recording,
                    _ => true,
                })
                .collect();
            if !matching_dir
                .iter()
                .any(|d| d.id.eq_ignore_ascii_case(target_id))
            {
                let valid: Vec<&str> = matching_dir.iter().map(|d| d.id.as_str()).collect();
                let hint = if valid.is_empty() {
                    format!("No active devices available in `{collection}`.")
                } else {
                    format!(
                        "Valid `{collection}` IDs: {} (inspect with `s2 {collection}`).",
                        valid.join(", ")
                    )
                };
                return Err(S2Error::Query {
                    domain: path.canonical.clone(),
                    message: format!(
                        "unknown reference ID `{target_id}` for `{}`",
                        path.canonical
                    ),
                    hint,
                });
            }
        }
        Ok(())
    }
}
