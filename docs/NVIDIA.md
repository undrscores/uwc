# NVIDIA

The proprietary driver works through the same GBM/KMS path as Mesa drivers, with these conditions:

- **Kernel modesetting must be on**: `nvidia_drm.modeset=1` (and `nvidia_drm.fbdev=1`) on the kernel command line,
  or `options nvidia_drm modeset=1 fbdev=1` in `/etc/modprobe.d/` plus an initramfs rebuild. uwc checks
  `/sys/module/nvidia_drm/parameters/modeset` and refuses to start with that instruction if it is off.
- **Driver 560 or newer** for explicit sync (`linux-drm-syncobj-v1`). NVIDIA has no implicit sync, so without it
  GL/Vulkan clients (browsers, games, Electron apps) can flicker or show old frames. uwc offers the protocol whenever the
  kernel driver supports syncobj eventfds and logs whether it did.
- If the pointer or fullscreen apps misbehave (flicker, a black screen, a wrong picture), try `hardware-cursor false` or
  `direct-scanout false` in `options`.
- Shaders are written for NVIDIA's stricter GLSL compiler: no implicit int/float conversion,
  no redefined builtins (uwm hit this with scenefx's `clamp`).

This has been run on NVIDIA hardware by the author; other cards and driver versions are untested.
