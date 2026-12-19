//! Cached renderer projection reads and the sanitized control summary.
//!
//! The cache holds only window rows without native write tokens, the
//! foreground/border/underlay presentation, and the renderer-only drop
//! preview. One-shot lanes never enter, and the sanitized summary is built
//! on demand from compact capture-retained facts.

use tiler_protocol::world_protocol::WORLD_MAX_REQUEST_BYTES;
use tiler_protocol::world_reply_write::CachedProjectionV4;

use super::WorldBroker;
use super::capture::CoverWitness;
use super::diagnostics::{DiagnosticsSnapshot, empty_world_summary};
#[cfg(test)]
use super::state::BROKER_VERSION;
use super::state::BrokerError;
use super::summary::{BrokerCall, BrokerCallSummary, BrokerOutcome, BrokerRoute};
#[cfg(test)]
use super::wire::json_string;
use super::wire::parse_read_request;

impl WorldBroker {
    /// Body-only projection of [`Self::read_presentation_call`].
    pub fn read_presentation(&self, request: &str) -> Result<String, BrokerError> {
        self.read_presentation_call(request).map(|call| call.body)
    }

    /// Read the cached accepted renderer projection with typed metadata:
    /// window rows without write tokens and the foreground, border, and
    /// underlay descriptors. Never carries the full state arrays, one-shot
    /// lanes, or pager. The preview carries drop geometry (`rect`,
    /// mover-home `sourceOut`/`sourceWs`, insertion-neighbor `win`,
    /// producing-gesture `producerInstance`/`producerSerial` or nulls when
    /// unproven; null when the cached reply carried none). Every served
    /// projection also binds the causal coverage the cached capture covered
    /// (`coveredInstance`/`coveredInvalid`, nulls when unproven). Missing
    /// proof yields no drawable coverage, never guessed truth.
    pub fn read_presentation_call(&self, request: &str) -> Result<BrokerCall, BrokerError> {
        if request.len() > WORLD_MAX_REQUEST_BYTES {
            return Err(BrokerError::Oversized);
        }
        let req = match parse_read_request(request) {
            Ok(req) => req,
            Err((kind, message)) => {
                return Ok(self.route_error_call(BrokerRoute::Read, kind, message));
            }
        };
        if self.phase_blocked() {
            return Ok(self.route_error_call(
                BrokerRoute::Read,
                super::KIND_LIFECYCLE_UNAVAILABLE,
                super::MSG_LIFECYCLE_UNAVAILABLE,
            ));
        }
        let Some(cached) = &self.presentation else {
            return Ok(self.route_error_call(
                BrokerRoute::Read,
                "not-ready",
                "no accepted capture",
            ));
        };
        let body = project_read(
            cached,
            self.generation(),
            &req,
            self.presentation_covered.as_ref(),
        );
        let mut summary = BrokerCallSummary::new(
            BrokerRoute::Read,
            BrokerOutcome::Presentation,
            self.generation_token.clone(),
        );
        if let Some(meta) = &self.presentation_meta {
            summary = summary.with_observation(meta.state_revision, meta.observation_seq);
        }
        Ok(BrokerCall::new(body, summary))
    }

    /// Read the read-only sanitized world summary. All map construction,
    /// workspace sorting/counting, alias generation, and JSON conversion
    /// happen here on demand; capture acceptance only retains the compact
    /// typed input. The first control read caches the exact JSON, and a
    /// repeated read serves it without rebuilding. No input means no
    /// accepted ready world yet: the empty success shape is returned.
    pub fn sanitized_world_summary(&mut self) -> String {
        if let Some(cached) = &self.diagnostics_json {
            return cached.clone();
        }
        let Some(input) = &self.diagnostics_input else {
            return empty_world_summary();
        };
        let host_owned = self
            .engine
            .capabilities()
            .is_some_and(|capabilities| capabilities.host_owned);
        let json = DiagnosticsSnapshot::from_input(input, host_owned).to_json();
        self.diagnostics_json = Some(json.clone());
        json
    }
}

/// Renderer-carried drop preview: the paint geometry plus subject proof,
/// with the producing native gesture when proven. Unproven previews ride
/// with null producer fields and the renderer hides them (fail closed).
#[cfg(test)]
#[derive(Debug, Clone)]
pub(super) struct CarriedPreview {
    geometry: serde_json::Value,
    producer: Option<(String, String)>,
}

#[cfg(test)]
impl CarriedPreview {
    pub(super) fn proven(
        geometry: Option<serde_json::Value>,
        assoc: &crate::host::kde::GestureAssoc,
    ) -> Option<Self> {
        geometry.map(|geometry| Self {
            geometry,
            producer: Some((assoc.instance.clone(), assoc.serial.clone())),
        })
    }

    pub(super) fn unproven(geometry: Option<serde_json::Value>) -> Option<Self> {
        geometry.map(|geometry| Self {
            geometry,
            producer: None,
        })
    }
}

/// Whether one accepted reply suspends its renderer-only drop preview:
/// the core published a focused-fullscreen suspension verdict for the
/// resolution (pointer) domain output of the retained `dragPreview`.
/// Mechanical consumption of the core-published verdict, no broker policy:
/// the mover-home source may differ, so a cross-output preview resolving
/// on another output stays intact.
#[cfg(test)]
pub(super) fn preview_suspended_by_presentation(encoded: &str) -> bool {
    serde_json::from_str::<serde_json::Value>(encoded)
        .ok()
        .and_then(|value| {
            let preview = value.get("dragPreview")?.as_object()?;
            let domain_out = preview
                .get("domainOut")
                .and_then(serde_json::Value::as_str)?;
            let suspended = value
                .get("presentation")?
                .get("suspendedOutput")
                .and_then(serde_json::Value::as_str)?;
            Some(domain_out == suspended)
        })
        .unwrap_or(false)
}

/// Renderer-only drop preview of one accepted reply: the paint geometry
/// plus the subject proof (`rect`, the mover-home `sourceOut`/`sourceWs`,
/// and the insertion-neighbor `win`) when the reply carried a retained
/// `dragPreview`, else `None`. Pure over the encoded reply; never touches
/// the engine. Core provenance (the `id`, the `hover` chain, the session
/// `rev`, the resolution `domainOut`/`domainWs`) never rides: the
/// subscriber paints from these fields plus the cached windows and
/// presentation, vets staleness through the projection
/// generation/revision/coverage, and applies live hide-only vetoes at
/// dispatch.
/// Malformed shapes fail closed to `None`, never a fabricated preview.
#[cfg(test)]
pub(super) fn drag_preview_of(encoded: &str) -> Option<serde_json::Value> {
    let value: serde_json::Value = serde_json::from_str(encoded).ok()?;
    let preview = value.get("dragPreview")?.as_object()?;
    let rect = preview.get("rect")?;
    if !rect
        .as_array()
        .is_some_and(|items| items.len() == 4 && items.iter().all(|item| item.as_i64().is_some()))
    {
        return None;
    }
    let source_out = preview
        .get("sourceOut")
        .and_then(serde_json::Value::as_str)?;
    let source_ws = preview
        .get("sourceWs")
        .and_then(serde_json::Value::as_str)?;
    let win = preview.get("win").and_then(serde_json::Value::as_str)?;
    Some(serde_json::json!({
        "rect": rect,
        "sourceOut": source_out,
        "sourceWs": source_ws,
        "win": win,
    }))
}

/// Project one accepted reply for the presentation cache: the retained
/// envelope (`v`, `outcome`, `rev`, `obs`), window rows with the native write
/// tokens (`frame_op`) and automatic-clear state stripped, the
/// foreground/border/underlay `presentation`, and the renderer-only drop
/// preview. Scopes, workspaces, outputs, and the pager never enter.
/// One-shot lanes (transfers, effects, settlements, warp) never enter, and
/// `dragPreview` enters only through the carried `preview` (paint `rect`,
/// mover-home source, insertion-neighbor window, producing-gesture identity
/// or nulls when unproven; null when no drop preview was published) plus
/// the causal coverage bound at read time. The `gen`/`req` binding is added
/// at read time.
#[cfg(test)]
pub(super) fn project_reply(encoded: &str, preview: Option<&CarriedPreview>) -> String {
    let value: serde_json::Value = serde_json::from_str(encoded).unwrap_or_default();
    let get = |key: &str| value.get(key).cloned().unwrap_or(serde_json::Value::Null);
    let mut windows = get("windows");
    if let Some(rows) = windows.as_array_mut() {
        for row in rows {
            if let Some(map) = row.as_object_mut() {
                map.remove("frame_op");
                if let Some(states) = map
                    .get_mut("state")
                    .and_then(serde_json::Value::as_array_mut)
                {
                    states.retain(|item| {
                        item.get("automaticClear") != Some(&serde_json::json!(true))
                    });
                }
            }
        }
    }
    let preview_value = match preview {
        None => serde_json::Value::Null,
        Some(carried) => {
            let mut geometry = carried.geometry.clone();
            if let Some(map) = geometry.as_object_mut() {
                match &carried.producer {
                    Some((instance, serial)) => {
                        map.insert("producerInstance".to_owned(), json_string(instance));
                        map.insert("producerSerial".to_owned(), json_string(serial));
                    }
                    None => {
                        map.insert("producerInstance".to_owned(), serde_json::Value::Null);
                        map.insert("producerSerial".to_owned(), serde_json::Value::Null);
                    }
                }
            }
            geometry
        }
    };
    let presentation = get("presentation");
    let kept = |key: &str| {
        presentation
            .get(key)
            .cloned()
            .unwrap_or(serde_json::Value::Null)
    };
    serde_json::json!({
        "v": BROKER_VERSION,
        "outcome": "presentation",
        "rev": get("rev"),
        "obs": get("obs"),
        "windows": windows,
        "presentation": {
            "foreground": kept("foreground"),
            "border": kept("border"),
            "underlay": kept("underlay"),
        },
        "preview": preview_value,
    })
    .to_string()
}

/// Serve one cached projection to a subscriber: bind the serving
/// generation, the read correlation, and the causal coverage the cached
/// capture covered (nulls when unproven: missing proof yields no drawable
/// coverage, never guessed truth).
pub(super) fn project_read(
    cached: &CachedProjectionV4,
    generation: &str,
    req: &str,
    covered: Option<&CoverWitness>,
) -> String {
    cached.bind_read(
        generation,
        req,
        covered.map(|witness| (witness.instance.as_str(), witness.counter.as_str())),
    )
}
