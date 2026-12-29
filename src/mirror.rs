//! A monitor that shows what another one shows (`monitor "HDMI-A-1" { mirror "eDP-1" }`), for a projector or a
//! television. It is no place of its own then: no windows, no bars, no spot next to the others. The picture is drawn
//! once more, at the size of the monitor it comes from, and put on this one as large as it fits.

use smithay::{
    backend::{
        allocator::Fourcc,
        renderer::{
            damage::OutputDamageTracker,
            element::{Id, RenderElement},
            gles::{GlesRenderer, GlesTexture},
            utils::DamageBag,
            Bind, Offscreen,
        },
    },
    output::Output,
    utils::{Buffer, Physical, Rectangle, Size, Transform},
};

use crate::{
    backend::across::{to_buffer, Picture, Shown},
    config::MonitorConfig,
    state::Uwc,
};

/// Which monitor output `name` shows, if not its own picture. `present` are the outputs that are connected and on: with
/// the other one gone it is a monitor like any other.
pub fn source(monitors: &[MonitorConfig], present: &[String], name: &str) -> Option<String> {
    let next = |name: &str| {
        let its = monitors.iter().find(|c| c.name == name)?.mirror.as_ref()?;
        present.contains(its).then_some(its)
    };
    let mut at = next(name)?;
    // One that mirrors a mirror shows what that one does; when they go round in a circle, each is on its own.
    for _ in monitors {
        match next(at) {
            Some(on) => at = on,
            None => return (at != name).then(|| at.clone()),
        }
    }
    None
}

/// The largest that `picture` can be on `screen`, in the middle.
fn fit(picture: Size<i32, Physical>, screen: Size<i32, Physical>) -> Rectangle<i32, Physical> {
    let f = (f64::from(screen.w) / f64::from(picture.w)).min(f64::from(screen.h) / f64::from(picture.h));
    let size = |v: i32| (f64::from(v) * f).round() as i32;
    let size = Size::from((size(picture.w).clamp(1, screen.w), size(picture.h).clamp(1, screen.h)));
    Rectangle::new(((screen.w - size.w) / 2, (screen.h - size.h) / 2).into(), size)
}

/// The picture on its way to the monitor that mirrors it.
pub struct Mirror {
    size: Size<i32, Physical>,
    scale: f64,
    texture: GlesTexture,
    tracker: OutputDamageTracker,
    /// Nothing was drawn yet, or something went wrong.
    fresh: bool,
    id: Id,
    damage: DamageBag<i32, Buffer>,
}

impl Mirror {
    pub fn new(renderer: &mut GlesRenderer, picture: Picture, format: Fourcc) -> Result<Mirror, String> {
        let Picture { size, scale, .. } = picture;
        let whole = to_buffer(Rectangle::from_size(size)).size;
        let texture = renderer.create_buffer(format, whole).map_err(|e| format!("a texture: {e}"))?;
        let tracker = OutputDamageTracker::new(size, scale, Transform::Normal);
        Ok(Mirror { size, scale, texture, tracker, fresh: true, id: Id::new(), damage: DamageBag::default() })
    }

    pub fn fits(&self, picture: Picture) -> bool {
        self.size == picture.size && self.scale == picture.scale
    }

    /// It is to be shown in another way than before: all of it is new.
    pub fn renew(&mut self) {
        self.id = Id::new();
    }

    /// Draw what changed in `elements`, and return the picture for a monitor of `screen` pixels.
    pub fn draw<E: RenderElement<GlesRenderer>>(
        &mut self,
        renderer: &mut GlesRenderer,
        elements: &[E],
        picture: Picture,
        screen: Size<i32, Physical>,
    ) -> Result<Shown, String> {
        // (True until all went well.)
        let age = usize::from(!std::mem::replace(&mut self.fresh, true));
        let mut fb = renderer.bind(&mut self.texture).map_err(|e| format!("bind: {e}"))?;
        let drawn = self.tracker.render_output(renderer, &mut fb, age, elements, picture.clear);
        let changed = drawn.map_err(|e| format!("render: {e:?}"))?.damage.cloned();
        drop(fb);
        self.fresh = false;
        if let Some(changed) = changed {
            let all = Rectangle::from_size(self.size);
            self.damage.add(changed.into_iter().filter_map(|r| r.intersection(all)).map(to_buffer));
        }
        let at = fit(self.size, screen);
        Ok(Shown::new(self.id.clone(), self.texture.clone(), self.size, at, self.damage.snapshot()))
    }
}

impl Uwc {
    /// Have output `name` show what `of` shows, or be a monitor of its own again (until the next config reload).
    pub fn set_mirror(&mut self, name: &str, of: Option<&str>) -> Result<(), String> {
        let is = |o: &&Output| Some(o.name().as_str()) == of;
        let on = || self.monitors.iter().map(|m| &m.output).chain(self.away.mirrors.iter().map(|(o, _)| o));
        if !on().any(|o| o.name() == name) {
            return Err(format!("no output `{name}`"));
        }
        if let Some(of) = of {
            if of == name || !on().any(|o| is(&o)) {
                return Err(format!("`{name}` cannot mirror `{of}`: that has to be another monitor that is on"));
            }
        }
        // The other way round now.
        if let Some(of) = of.filter(|of| self.away.mirrors.iter().any(|(o, on)| o.name() == *of && on == name)) {
            self.config.monitor_mut(of).mirror = None;
        }
        self.config.monitor_mut(name).mirror = of.map(str::to_string);
        self.monitor_config_changed();
        Ok(())
    }

    /// The action `mirror-monitors`: all other monitors show this one, or are their own again.
    pub fn toggle_mirrors(&mut self) {
        let mirrors: Vec<String> = self.away.mirrors.iter().map(|(o, _)| o.name()).collect();
        let on = mirrors.is_empty();
        let Some(this) = self.monitors.get(self.cur).map(|m| m.output.name()) else { return };
        let others = self.monitors.iter().map(|m| m.output.name()).filter(|name| *name != this);
        let change: Vec<String> = if on { others.collect() } else { mirrors };
        if change.is_empty() {
            return;
        }
        for name in change {
            self.config.monitor_mut(&name).mirror = on.then(|| this.clone());
        }
        if on {
            self.config.monitor_mut(&this).mirror = None;
        }
        self.monitor_config_changed();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn who_shows_what() {
        let mirror = |name: &str, of: &str| {
            let mut c = MonitorConfig::new(name);
            c.mirror = Some(of.into());
            c
        };
        let monitors = [mirror("B", "A"), mirror("C", "B"), mirror("D", "E"), mirror("E", "D"), mirror("F", "F")];
        let of = |present: &str, name| source(&monitors, &present.chars().map(String::from).collect::<Vec<_>>(), name);
        assert_eq!(of("AB", "B").as_deref(), Some("A"));
        assert_eq!(of("B", "B"), None, "the other one is gone");
        assert_eq!(of("AB", "A"), None);
        assert_eq!(of("ABC", "C").as_deref(), Some("A"), "a mirror of a mirror");
        assert_eq!(of("BC", "C").as_deref(), Some("B"));
        assert_eq!((of("DE", "D"), of("DE", "E"), of("F", "F")), (None, None, None), "in a circle");
    }

    #[test]
    fn as_large_as_it_fits() {
        let fits = |p: (i32, i32), s: (i32, i32)| fit(p.into(), s.into());
        assert_eq!(fits((1920, 1080), (1920, 1080)), Rectangle::from_size((1920, 1080).into()));
        assert_eq!(fits((1920, 1200), (1920, 1080)), Rectangle::new((96, 0).into(), (1728, 1080).into()));
        assert_eq!(fits((800, 600), (1280, 1024)), Rectangle::new((0, 32).into(), (1280, 960).into()));
    }
}
