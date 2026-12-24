//! Numeric, read-only snapshot for the window's native inspector. Never
//! send a server string, text, key, handler name or property value.
use super::{Backend, Driver, Payload, Request, Wire, R, W};
use eui_proto::NodeKind;
use eui_tree::NodeIx;

pub(crate) const PAGE: usize = 8;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Item {
    pub id: u64,
    pub kind: NodeKind,
}

impl Item {
    fn get(d: &Driver, ix: NodeIx) -> Option<Self> {
        let n = d.session().node(ix)?;
        Some(Self { id: (u64::from(n.owner) << 32) | u64::from(n.id), kind: n.kind })
    }

    fn put(self, w: &mut W) {
        w.u64(self.id);
        w.u8(self.kind as u8);
    }

    fn read(r: &mut R<'_>) -> Wire<Self> {
        let id = r.u64()?;
        if id >> 48 != 0 || id as u32 == 0 {
            return Err("invalid inspector id");
        }
        Ok(Self { id, kind: NodeKind::from_u8(r.u8()?).map_err(|_| "invalid inspector kind")? })
    }
}

/// A bounded view of one component and its immediate neighbourhood.
#[derive(Clone, Debug, PartialEq)]
pub struct Inspection {
    pub(crate) selected: Item,
    pub(crate) parent: Option<Item>,
    pub(crate) children: Vec<Item>,
    pub(crate) total: u32,
    pub(crate) rect: Option<[f32; 4]>,
    pub(crate) padding: [f32; 4],
    pub(crate) margin: [f32; 4],
    pub(crate) style: u32,
    pub(crate) props: u32,
    pub(crate) handlers: u32,
    pub(crate) focused: bool,
    pub(crate) layouts: u64,
}

impl Inspection {
    pub(super) fn query(d: &Driver, id: u64, point: Option<(f32, f32)>, offset: u32) -> Option<Box<Self>> {
        let s = d.session();
        let ix = if let Some((x, y)) = point {
            d.layout().hit(s, x, y)?
        } else if id == 0 {
            d.focused().or_else(|| s.root())?
        } else {
            s.lookup_in((id >> 32) as u16, id as u32)?
        };
        let node = s.node(ix)?;
        let style = d.inspected_style(ix);
        let edges = |e: eui_layout::Edges| [e.t, e.r, e.b, e.l];
        Some(Box::new(Self {
            selected: Item::get(d, ix)?,
            parent: Item::get(d, node.parent),
            children: node.children.iter().skip(offset as usize).take(PAGE).filter_map(|&child| Item::get(d, child)).collect(),
            total: node.children.len() as u32,
            rect: d.layout().rect(ix).map(|r| [r.x, r.y, r.w, r.h]),
            padding: edges(style.padding),
            margin: edges(style.margin),
            focused: d.focused() == Some(ix),
            style: node.style,
            props: node.props.len() as u32,
            handlers: node.handlers.len() as u32,
            layouts: d.relayouts(),
        }))
    }

    pub(super) fn put(&self, w: &mut W) {
        self.selected.put(w);
        w.bool(self.parent.is_some());
        if let Some(parent) = self.parent {
            parent.put(w);
        }
        w.u8(self.children.len() as u8);
        for child in &self.children {
            child.put(w);
        }
        w.u32(self.total);
        w.bool(self.rect.is_some());
        if let Some(rect) = self.rect {
            w.f4(rect);
        }
        w.f4(self.padding);
        w.f4(self.margin);
        w.u32(self.style);
        w.u32(self.props);
        w.u32(self.handlers);
        w.bool(self.focused);
        w.u64(self.layouts);
    }

    pub(super) fn read(r: &mut R<'_>) -> Wire<Box<Self>> {
        let selected = Item::read(r)?;
        let parent = r.bool()?.then(|| Item::read(r)).transpose()?;
        let count = usize::from(r.u8()?);
        if count > PAGE {
            return Err("too many inspector children");
        }
        let children = (0..count).map(|_| Item::read(r)).collect::<Wire<_>>()?;
        let total = r.u32()?;
        let has_rect = r.bool()?;
        let mut coords = || -> Wire<[f32; 4]> {
            let v = r.f4()?;
            if !v.iter().all(|n| n.is_finite() && n.abs() <= 1e9) {
                return Err("invalid inspector geometry");
            }
            Ok(v)
        };
        let rect = has_rect.then(&mut coords).transpose()?;
        let padding = coords()?;
        let margin = coords()?;
        Ok(Box::new(Self { selected, parent, children, total, rect, padding, margin, style: r.u32()?, props: r.u32()?, handlers: r.u32()?, focused: r.bool()?, layouts: r.u64()? }))
    }
}

impl Backend {
    /// Inspect by owner and node id, or hit-test the last layout at a point in app pixels.
    /// Zero selects the focused node or root. A point takes precedence.
    pub(crate) fn inspect(&self, id: u64, point: Option<(f32, f32)>, offset: u32) -> Option<Box<Inspection>> {
        if let Some(result) = self.with_local(|d| Inspection::query(d, id, point, offset)) {
            return result;
        }
        self.with_worker(|w| match w.call(&Request::Inspect(id, point, offset))?.payload {
            Payload::Inspection(result) => result,
            _ => None,
        })?
    }
}
