//! The launch step: open the page with the staged browser settings, clock,
//! mocks, session, dialogs and downloads in place.

use super::*;

impl WebAppDriver {
    /// `command` is the URL to open; `window_name` is unused for web.
    pub(super) fn launch_impl(
        &mut self,
        command: &str,
        _window_name: &str,
        _timeout: Duration,
    ) -> Result<(), DriverError> {
        self.observed_collections.clear();
        let staged_browser = self.staged_browser.take();
        // Extra Chrome flags only apply at process start: swap in a
        // PRIVATE browser for this flow (a plain tab on it is already
        // isolated), paying its cold start instead of sharing.
        if let Some(config) = &staged_browser {
            if !config.args.is_empty() {
                if self.kept {
                    return Err(DriverError::Browser(
                        "a flow with `browser.args` cannot keep its browser open: the flags \
                         only apply to a browser flowproof launches itself"
                            .into(),
                    ));
                }
                self.browser = launch_browser(&config.args)
                    .map_err(|e| DriverError::Browser(e.to_string()))?;
                self.context_id = None;
            }
        }
        // On the shared browser, open the tab INSIDE this flow's isolated
        // context so its cookies/storage never touch another flow's.
        let tab = match &self.context_id {
            Some(id) => self.browser.new_tab_with_options(CreateTarget {
                url: "about:blank".to_string(),
                browser_context_id: Some(id.clone()),
                left: None,
                top: None,
                width: None,
                height: None,
                window_state: None,
                enable_begin_frame_control: None,
                new_window: None,
                background: None,
                for_tab: None,
                hidden: None,
            }),
            None if self.attached => self.kept_page(),
            None => private_flow_tab(&self.browser),
        }
        .map_err(|e| web_err("opening tab", e))?;
        // A visible flow is the only Chrome window the user should have to
        // manage. Chromium's default launch bounds can be a narrow utility
        // window (and an incognito context used to create another one), so
        // present the privately-owned headed window at the desktop's normal
        // maximized size. Device emulation below still pins the page viewport
        // when the spec requests one.
        // A kept browser is as it was started, whatever this run asked for.
        let headed = self.kept_headed.unwrap_or_else(headed_requested);
        present_headed_window(tab.as_ref(), headed)?;
        // Viewport/UA emulation BEFORE navigation, so the app boots into
        // the emulated device (responsive breakpoints, UA sniffing). NOT
        // best-effort: a flow recorded mobile must never run desktop.
        if let Some(config) = &staged_browser {
            if let Some(vp) = &config.viewport {
                tab.call_method(Emulation::SetDeviceMetricsOverride {
                    width: vp.width,
                    height: vp.height,
                    device_scale_factor: vp.device_scale_factor,
                    mobile: vp.mobile,
                    scale: None,
                    screen_width: None,
                    screen_height: None,
                    position_x: None,
                    position_y: None,
                    dont_set_visible_size: None,
                    screen_orientation: None,
                    viewport: None,
                    display_feature: None,
                    device_posture: None,
                })
                .map_err(|e| web_err("emulating viewport", e))?;
                if vp.touch {
                    tab.call_method(Emulation::SetTouchEmulationEnabled {
                        enabled: true,
                        max_touch_points: Some(1),
                    })
                    .map_err(|e| web_err("emulating touch", e))?;
                }
            }
            if let Some(ua) = &config.user_agent {
                tab.set_user_agent(ua, None, None)
                    .map_err(|e| web_err("overriding user agent", e))?;
            }
            // A pinned clock (GAP-P): a Date shim injected before any page
            // script runs, plus a CDP timezone override. NOT best-effort - a
            // date-dependent flow that silently ran at wall time would test
            // the wrong thing, so an install failure aborts the flow.
            if let Some(clock) = &config.clock {
                let shim = clock_shim(&clock.at);
                tab.call_method(Page::AddScriptToEvaluateOnNewDocument {
                    source: shim,
                    world_name: None,
                    include_command_line_api: None,
                    run_immediately: None,
                })
                .map_err(|e| web_err("pinning the clock", e))?;
                if let Some(tz) = &clock.timezone {
                    tab.call_method(Emulation::SetTimezoneOverride {
                        timezone_id: tz.clone(),
                    })
                    .map_err(|e| web_err("pinning the timezone", e))?;
                }
            }
            // Pinned randomness, on the clock's terms: injected before any
            // page script, and NOT best-effort. A flow that silently ran
            // against real randomness would enter a value the page never
            // generated and fail somewhere else entirely.
            if let Some(random) = &config.random {
                tab.call_method(Page::AddScriptToEvaluateOnNewDocument {
                    source: random_shim(random.seed),
                    world_name: None,
                    include_command_line_api: None,
                    run_immediately: None,
                })
                .map_err(|e| web_err("pinning randomness", e))?;
            }
            // Consent dialogs (#815): on the clock's terms too, since a
            // dialog left over the page blocks the flow's next click.
            if config.reject_consent {
                tab.call_method(Page::AddScriptToEvaluateOnNewDocument {
                    source: CONSENT_JS.to_string(),
                    world_name: None,
                    include_command_line_api: None,
                    run_immediately: None,
                })
                .map_err(|e| web_err("installing consent handling", e))?;
            }
        }
        // An attached browser is already signed in to wherever it was left.
        if let Some(session) = self.staged_session.take().filter(|_| !self.attached) {
            self.seed_script = Self::apply_session(&tab, &session, command)?;
        }
        // Network mocks: install interception BEFORE navigation so even the
        // first document's subresources are answerable. Unlike the console
        // listener this is NOT best-effort — a mock that silently failed to
        // install would change what the flow tests.
        if !self.staged_mocks.is_empty() {
            let mocks = std::mem::take(&mut self.staged_mocks);
            tab.enable_fetch(None, None)
                .map_err(|e| web_err("enabling network interception", e))?;
            tab.enable_request_interception(Arc::new(
                move |_transport: Arc<headless_chrome::browser::transport::Transport>,
                      _session: headless_chrome::browser::transport::SessionId,
                      event: headless_chrome::protocol::cdp::Fetch::events::RequestPausedEvent| {
                    use headless_chrome::browser::tab::RequestPausedDecision;
                    use headless_chrome::protocol::cdp::Fetch;
                    let url = &event.params.request.url;
                    let method = event.params.request.method.to_ascii_uppercase();
                    // Mocked responses must carry permissive CORS headers:
                    // the page's origin differs from the mocked host, and a
                    // fulfilled response is still subject to CORS — without
                    // them the fetch rejects and the mock looks dead.
                    let cors = |ct: Option<&str>| {
                        let mut headers = vec![
                            Fetch::HeaderEntry {
                                name: "access-control-allow-origin".into(),
                                value: "*".into(),
                            },
                            Fetch::HeaderEntry {
                                name: "access-control-allow-methods".into(),
                                value: "*".into(),
                            },
                            Fetch::HeaderEntry {
                                name: "access-control-allow-headers".into(),
                                value: "*".into(),
                            },
                        ];
                        if let Some(ct) = ct {
                            headers.push(Fetch::HeaderEntry {
                                name: "content-type".into(),
                                value: ct.to_string(),
                            });
                        }
                        headers
                    };
                    let any_match = mocks.iter().any(|m| url.contains(&m.url_contains));
                    // CORS preflight for a mocked URL: answer it ourselves —
                    // the real host may not even exist.
                    if method == "OPTIONS" && any_match {
                        return RequestPausedDecision::Fulfill(Fetch::FulfillRequest {
                            request_id: event.params.request_id.clone(),
                            response_code: 204,
                            response_headers: Some(cors(None)),
                            binary_response_headers: None,
                            body: None,
                            response_phrase: None,
                        });
                    }
                    let rule = mocks.iter().find(|m| {
                        url.contains(&m.url_contains)
                            && m.method.as_ref().is_none_or(|want| *want == method)
                    });
                    match rule {
                        Some(m) => RequestPausedDecision::Fulfill(Fetch::FulfillRequest {
                            request_id: event.params.request_id.clone(),
                            response_code: u32::from(m.status),
                            response_headers: Some(cors(Some(&m.content_type))),
                            binary_response_headers: None,
                            body: Some(base64_encode(&m.body)),
                            response_phrase: None,
                        }),
                        None => RequestPausedDecision::Continue(None),
                    }
                },
            ))
            .map_err(|e| web_err("installing network mocks", e))?;
        }
        // In-flight request tracking (H2's fix): subscribe BEFORE navigation
        // so a request that starts during boot is counted from the start.
        // Reset to zero on every launch - a prior flow's count must not leak
        // into this one's settle checks. Best-effort, matching every other
        // listener here: a page whose Network domain can't be enabled just
        // means `network_idle()` always reads true, degrading to the old
        // DOM-shape-only behaviour rather than failing the launch.
        // New state also isolates late events from a previous launch's tab.
        self.network_inflight = Arc::default();
        if tab
            .call_method(Network::Enable {
                max_total_buffer_size: None,
                max_resource_buffer_size: None,
                max_post_data_size: None,
                report_direct_socket_traffic: None,
                enable_durable_messages: None,
            })
            .is_ok()
        {
            let inflight = self.network_inflight.clone();
            let listener = move |event: &headless_chrome::protocol::cdp::types::Event| {
                use headless_chrome::protocol::cdp::types::Event;
                match event {
                    Event::NetworkRequestWillBeSent(event)
                        if !NetworkActivity::is_long_lived(event.params.Type.as_ref()) =>
                    {
                        inflight.started(&event.params.request_id);
                    }
                    Event::NetworkLoadingFinished(event) => {
                        inflight.finished(&event.params.request_id);
                    }
                    Event::NetworkLoadingFailed(event) => {
                        inflight.finished(&event.params.request_id);
                    }
                    _ => {}
                }
            };
            tab.add_event_listener(Arc::new(listener)).ok();
        }
        // Console tail: subscribe BEFORE navigation so boot-time errors are
        // captured too. Best-effort — a page without console history still
        // yields a DOM snapshot on failure.
        if tab.enable_log().and_then(|t| t.enable_runtime()).is_ok() {
            let buffer = self.console.clone();
            let listener = move |event: &headless_chrome::protocol::cdp::types::Event| {
                use headless_chrome::protocol::cdp::types::Event;
                let line = match event {
                    Event::LogEntryAdded(e) => Some(format!(
                        "[{:?}] {}",
                        e.params.entry.level, e.params.entry.text
                    )),
                    Event::RuntimeExceptionThrown(e) => {
                        Some(format!("[exception] {}", e.params.exception_details.text))
                    }
                    _ => None,
                };
                if let Some(line) = line {
                    let mut buf = buffer.lock().unwrap_or_else(|e| e.into_inner());
                    if buf.len() >= CONSOLE_TAIL_CAP {
                        buf.pop_front();
                    }
                    buf.push_back(line);
                }
            };
            tab.add_event_listener(Arc::new(listener)).ok();
        }
        // Flow-wide native-dialog handler. `Page.enable` (already called at
        // tab creation) makes `javascriptDialogOpening` fire. The listener
        // runs on the tab's own event thread, so it answers the dialog the
        // instant it opens - a JS dialog blocks JS synchronously, and the
        // main path is meanwhile blocked inside the click that opened it. An
        // ARMED disposition wins for the declared step; everything else is
        // dismissed and recorded as UNEXPECTED so its step fails rather than
        // hangs. Both directions are deterministic.
        {
            // Fresh state per launch: a prior flow's arming must not leak.
            *self.dialogs.lock().unwrap_or_else(|e| e.into_inner()) = DialogState::default();
            let dialogs = self.dialogs.clone();
            let dialog_tab = tab.clone();
            let listener = move |event: &headless_chrome::protocol::cdp::types::Event| {
                use headless_chrome::protocol::cdp::types::Event;
                let Event::PageJavascriptDialogOpening(opening) = event else {
                    return;
                };
                let dialog_type = match opening.params.Type {
                    Page::DialogType::Alert => "alert",
                    Page::DialogType::Confirm => "confirm",
                    Page::DialogType::Prompt => "prompt",
                    Page::DialogType::Beforeunload => "beforeunload",
                };
                let message = opening.params.message.clone();
                // Decide under the lock, then release it BEFORE the CDP call
                // so nothing holds the state mutex across transport I/O.
                let armed = {
                    let mut state = dialogs.lock().unwrap_or_else(|e| e.into_inner());
                    state.armed.take()
                };
                let handle = dialog_tab.get_dialog();
                // Record the outcome BEFORE answering the dialog. Answering
                // unblocks the renderer, which lets the click command that
                // opened the dialog return on the main thread; recording
                // first guarantees the driver sees this outcome by the time
                // that click returns, with no race between the two threads.
                match armed {
                    Some(arm) => {
                        let accept =
                            matches!(arm.disposition, flowproof_driver::DialogDisposition::Accept);
                        let reply = if accept { arm.reply.clone() } else { None };
                        {
                            let mut state = dialogs.lock().unwrap_or_else(|e| e.into_inner());
                            state.fired = Some(flowproof_driver::FiredDialog {
                                dialog_type: dialog_type.to_string(),
                                message,
                                accepted: accept,
                                reply: reply.clone(),
                            });
                        }
                        let _ = if accept {
                            handle.accept(reply)
                        } else {
                            handle.dismiss()
                        };
                    }
                    None => {
                        // Safety net: record the undeclared dialog, then
                        // dismiss it so the page unblocks and its step fails.
                        {
                            let mut state = dialogs.lock().unwrap_or_else(|e| e.into_inner());
                            state.unexpected = Some(flowproof_driver::FiredDialog {
                                dialog_type: dialog_type.to_string(),
                                message,
                                accepted: false,
                                reply: None,
                            });
                        }
                        let _ = handle.dismiss();
                    }
                }
            };
            tab.add_event_listener(Arc::new(listener)).ok();
        }
        // Downloads: enabled on every launch, regardless of whether
        // `browser:` was declared — `Wait until the download completes as
        // <name>` is a step grammar, not gated behind browser setup.
        // `config.downloads_dir` if staged, else a fresh per-launch temp
        // directory this driver owns; either way `Page.setDownloadBehavior`
        // is what makes headless Chrome write the file at all instead of
        // silently discarding it.
        let downloads_dir = staged_browser
            .as_ref()
            .and_then(|config| config.downloads_dir.clone())
            .unwrap_or_else(fresh_downloads_dir);
        std::fs::create_dir_all(&downloads_dir)
            .map_err(|e| web_err("creating the downloads directory", e))?;
        tab.call_method(Page::SetDownloadBehavior {
            behavior: Page::SetDownloadBehaviorBehaviorOption::Allow,
            download_path: Some(downloads_dir.display().to_string()),
        })
        .map_err(|e| web_err("enabling downloads", e))?;
        // Snapshot what's already finished in this directory BEFORE the
        // flow's triggering step ever runs. This is what closes the #489
        // race: a download that finishes between the trigger step and the
        // later `wait_for_download` call was never in this snapshot, so it
        // correctly reads as new instead of being lost to a call-time
        // re-diff. For a pinned/reused `downloads_dir` it also preserves
        // the original intent of excluding files left over from an earlier
        // launch.
        self.claimed_downloads = list_finished_downloads(&downloads_dir)?
            .into_iter()
            .collect();
        self.downloads_dir = Some(downloads_dir);
        // Attached: carry on from the page the earlier run left, not `url:`.
        if !self.attached {
            tab.navigate_to(command)
                .map_err(|e| web_err(&format!("navigating to {command}"), e))?;
            tab.wait_until_navigated()
                .map_err(|e| web_err("waiting for page load", e))?;
        }
        self.tab = Some(tab);
        // The first document has now run the seed. Drop the script so no
        // later navigation re-seeds over what the flow has since changed.
        self.drop_seed_script();
        Ok(())
    }
}
