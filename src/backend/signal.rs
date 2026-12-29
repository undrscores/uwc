//! What a monitor is told about the numbers it gets: ordinary ones, or those of HDR (hdr.rs). The kernel has properties
//! of the connector for that, and passes them on over the cable.

use smithay::{
    backend::drm::DrmDeviceFd,
    reexports::drm::control::{
        atomic::AtomicModeReq,
        connector,
        property::{self, ValueType},
        AtomicCommitFlags, Device as _, RawResourceHandle,
    },
};

use crate::hdr::{Can, Light};

/// The properties of one connector.
pub struct Signal {
    fd: DrmDeviceFd,
    connector: connector::Handle,
    /// What the monitor says it can.
    pub can: Can,
    metadata: property::Handle,
    /// Which colors: the property, its value for ordinary ones and that for BT.2020. Not every driver has it.
    colorspace: Option<(property::Handle, u64, u64)>,
    /// How many bits a color may take: the property, its value before, and what HDR wants of it.
    bits: Option<(property::Handle, u64, u64)>,
}

impl Signal {
    pub fn new(fd: DrmDeviceFd, connector: connector::Handle) -> Result<Signal, String> {
        let all = fd.get_properties(connector).map_err(|e| format!("its properties: {e}"))?;
        let (handles, values) = all.as_props_and_values();
        let (mut can, mut metadata, mut colorspace, mut bits) = (Can::default(), None, None, None);
        for (&handle, &value) in handles.iter().zip(values) {
            let Ok(info) = fd.get_property(handle) else { continue };
            match (info.name().to_str().unwrap_or_default(), info.value_type()) {
                ("EDID", _) => can = fd.get_property_blob(value).map(|edid| Can::of_edid(&edid)).unwrap_or_default(),
                ("HDR_OUTPUT_METADATA", _) => metadata = Some(handle),
                ("Colorspace", ValueType::Enum(names)) => {
                    let of = |name: &str| {
                        let its = names.values().1.iter().find(|v| v.name().to_str() == Ok(name));
                        its.map(property::EnumValue::value)
                    };
                    colorspace = of("Default").zip(of("BT2020_RGB")).map(|(no, yes)| (handle, no, yes));
                }
                ("max bpc", ValueType::UnsignedRange(_, most)) => bits = Some((handle, value, value.max(10).min(most))),
                _ => {}
            }
        }
        let metadata = metadata.ok_or("the driver cannot tell a monitor about HDR on this connector")?;
        Ok(Signal { fd, connector, can, metadata, colorspace, bits })
    }

    /// Tell the monitor that HDR follows, or ordinary pictures.
    pub fn set(&self, light: Option<&Light>) -> std::io::Result<()> {
        let blob = match light {
            Some(light) => match self.fd.create_property_blob(&light.metadata())? {
                property::Value::Blob(id) => id,
                _ => 0,
            },
            None => 0,
        };
        let mut change = AtomicModeReq::new();
        let connector: RawResourceHandle = self.connector.into();
        change.add_raw_property(connector, self.metadata, blob);
        for (handle, plain, hdr) in self.colorspace.into_iter().chain(self.bits) {
            change.add_raw_property(connector, handle, if light.is_some() { hdr } else { plain });
        }
        let done = self.fd.atomic_commit(AtomicCommitFlags::ALLOW_MODESET, change);
        // (The kernel keeps it for as long as it is in use.)
        if blob != 0 {
            let _ = self.fd.destroy_property_blob(blob);
        }
        done
    }

    /// Whatever ran before uwc, or in the meantime, may have left it in HDR mode.
    pub fn reset(&self) {
        let left = self.fd.get_properties(self.connector).is_ok_and(|all| {
            let (handles, values) = all.as_props_and_values();
            handles.iter().zip(values).any(|(h, v)| *h == self.metadata && *v != 0)
        });
        if left {
            if let Err(e) = self.set(None) {
                tracing::debug!("taking a monitor out of HDR mode: {e}");
            }
        }
    }
}

/// uwc stops, or does not use the monitor any more.
impl Drop for Signal {
    fn drop(&mut self) {
        self.reset();
    }
}
