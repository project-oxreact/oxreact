// SPDX-License-Identifier: MIT
//! Mouse boundaries caused by presentation alone. Use the same immutable
//! hit tree as input, including the embedding transforms and scroll offsets.
use super::{CompactDocument, DocumentId, DocumentNode, NodeId, hook};
use oxreact_paint::{HitSnapshot, hit_test};
use oxreact_types::Point;

#[derive(Clone, Copy, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct Fields {
    pointer_id: i32,
    buttons: u16,
    pressure: f64,
    #[serde(default)]
    alt_key: bool,
    #[serde(default)]
    ctrl_key: bool,
    #[serde(default)]
    meta_key: bool,
    #[serde(default)]
    shift_key: bool,
}

#[derive(Clone, Copy)]
pub(crate) struct Mouse {
    position: Point,
    scale: f64,
    local: Point,
    target: DocumentNode,
    fields: Fields,
}

impl Mouse {
    fn at_scale(self, scale: f64) -> Point {
        let ratio = (self.scale / scale) as f32;
        Point {
            x: self.position.x * ratio,
            y: self.position.y * ratio,
        }
    }
}

impl CompactDocument {
    /// Remember a real mouse event at its window CSS position. The dispatch
    /// fields, in contrast, contain coordinates local to the target document.
    pub fn record_mouse(&self, position: Point, target: DocumentNode, fields: &serde_json::Value) {
        use serde::Deserialize;
        self.mouse
            .set(Fields::deserialize(fields).ok().map(|data| Mouse {
                position,
                scale: self.bridge.tick().viewport.scale,
                target,
                local: Point {
                    x: fields["x"].as_f64().unwrap_or(position.x.into()) as f32,
                    y: fields["y"].as_f64().unwrap_or(position.y.into()) as f32,
                },
                fields: data,
            }));
    }

    /// Discard the stationary pointer on cancellation or leaving the window.
    pub fn clear_mouse(&self) {
        self.mouse.set(None);
    }

    /// The presenter can use this to wake an idle window on a target change.
    pub fn mouse_target(&self) -> Option<(Point, DocumentNode)> {
        let mouse = self.mouse.get()?;
        Some((
            mouse.at_scale(self.bridge.tick().viewport.scale),
            mouse.target,
        ))
    }

    /// Reconcile one presentation. Return the new routing document only
    /// when a boundary was crossed. An unchanged hit never enters the VM.
    pub fn reconcile_mouse(&self, snapshot: &HitSnapshot) -> Result<Option<DocumentId>, String> {
        let Some(mouse) = self.mouse.get() else {
            return Ok(None);
        };
        let point = mouse.at_scale(snapshot.viewport.scale);
        let (target, local) = hit_test(snapshot, point)
            .map(|hit| (hit.document.node(hit.target), hit.local))
            .unwrap_or((DocumentId::ROOT.node(NodeId::NONE), point));
        let old = mouse.target;
        if target == old || self.bridge.document(target.document).is_none() {
            return Ok(None);
        }

        let fields = mouse.fields;
        self.enter("pointer boundary", |ctx, root| {
            let dispatch = |to: DocumentNode, related: NodeId, p: Point| {
                let Some(owner) = self.realm(ctx, root, to.document)? else {
                    return Ok(());
                };
                hook(&owner, "enter")?.call::<_, ()>(())?;
                let data = rquickjs::Object::new(owner.ctx().clone())?;
                data.set("x", p.x)?;
                data.set("y", p.y)?;
                data.set("pointerId", fields.pointer_id)?;
                data.set("buttons", fields.buttons)?;
                data.set("pressure", fields.pressure)?;
                data.set("altKey", fields.alt_key)?;
                data.set("ctrlKey", fields.ctrl_key)?;
                data.set("metaKey", fields.meta_key)?;
                data.set("shiftKey", fields.shift_key)?;
                hook(&owner, "boundary")?.call::<_, ()>((to.node.raw(), related.raw(), data))?;
                self.checkpoint(ctx, root)?;
                self.flush_all(ctx, root)
            };
            // While captured the geometric hit is not the hover target.
            // Keep the old target so the next presentation can reconcile
            // after an explicit release, even within the same document.
            let previous = self.realm(ctx, root, old.document)?;
            if let Some(previous) = &previous
                && hook(previous, "captures")?.call::<_, bool>((fields.pointer_id,))?
            {
                return Ok(None);
            }
            let related = if old.document == target.document {
                old.node
            } else {
                if previous.is_some() {
                    let exit = snapshot
                        .document_point(old.document, point)
                        .unwrap_or(mouse.local);
                    dispatch(old.document.node(NodeId::NONE), NodeId::NONE, exit)?;
                }
                // A leave handler (including its promise jobs) can navigate
                // the destination. Never reuse the node ID in a replacement.
                if self.realm(ctx, root, target.document)?.is_none() {
                    self.mouse.set(Some(Mouse {
                        target: old.document.node(NodeId::NONE),
                        ..mouse
                    }));
                    return Ok(None);
                }
                NodeId::NONE
            };
            self.mouse.set(Some(Mouse {
                target,
                local,
                ..mouse
            }));
            dispatch(target, related, local)?;
            Ok(Some(target.document))
        })
    }
}
