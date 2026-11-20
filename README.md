<p align="center"><img src="docs/venera.png" width="160" alt="Venera logo"></p>

<h1 align="center">Venera</h1>

Hardware-accelerated Direct3D 9/10/11/12, Vulkan and OpenGL for Windows guests in QEMU. Rendering runs on the host
GPU through Venus.

*Venera: the Soviet landers, the first craft to land on another planet and the first to send back pictures through its
crushing, opaque air.*

Discuss in: [![Telegram group](https://img.shields.io/badge/Telegram-group-26A5E4?logo=telegram&logoColor=white)](https://t.me/+pbvGcZWzH3RmNDA1)

<img width="2494" height="1600" alt="image" src="https://github.com/user-attachments/assets/e7d4d665-e9e5-4303-8c13-f6ba02637a70" />

## How it works


![Layers from applications down to the host GPU](docs/architecture.svg)

- **DXVK and vkd3d-proton translate Direct3D to Vulkan.** `venera_d3d11.dll` implements the D3D10/11 user-mode driver
  interface (DDI) on top of DXVK. `venera_d3d12.dll` implements the D3D12 DDI on top of vkd3d-proton. D3D9 runs on Windows' own
  D3D9On12 adapter over `venera_d3d12.dll`. Windows' D3D runtime lowers the application's API calls to DDI calls, and our UMDs raise
  them back to API calls for DXVK and vkd3d-proton. Looks a bit insane, but it lets us ship a regular driver
  instead of replacing or injecting system DLLs, which breaks in various ways. The adapter is thin anyways, and it also
  let us handle compatibility issues without touching DXVK or vkd3d-proton code.
- **Venus takes the Vulkan calls to the host.** Mesa's Venus driver on guest's side encodes Vulkan calls into a command stream and submits to virtio-gpu. Vulkan applications reach it through the Vulkan loader, and OpenGL goes through Mesa's zink. virglrenderer on the host decodes the stream and replays it on the host's Vulkan driver.

- **yttrium's kernel driver makes virtio-gpu a WDDM device.** `viogpu3d.sys` is the Windows display miniport for
  virtio-gpu. It creates the Venus contexts, submits their command streams, manages blob resources and fences, and
  handles scanout, vsync and the cursor.

## Required configuration

### Host

Tested with QEMU 11.1.1 and virglrenderer 1.3.0.

- QEMU with Venus support in virtio-gpu. virglrenderer must be built with Venus (`-Dvenus=true`).
- A host Vulkan driver.

Setup: [with libvirt (virt-manager)](docs/libvirt.md) or [with QEMU directly](docs/qemu.md).

If you don't want to apply any patches on the host while getting the best experience, it's better
to use a QEMU launch script with SDL. Nvidia GPUs need a set of patches applied to QEMU anyway.

### Guest

- Windows 11, x64. Tested on 25H2.
- Secure Boot off. Or you buy me a Windows driver certificate.


Also check [Software Compatibility Notes](docs/compatibility/software) for a list of workarounds for some software.

## Installing

Run `venera-setup.exe` in the guest. Download builds from the [Actions](https://github.com/Aleksanaa/venera/actions)
page and tagged releases.

Do take a VM snapshot first.

After installation, you can run Venera Display Control Panel from start menu. It can help you diagnose issues
and download updates.

Setup offers Graphics, Panel, Debug collector, and VirtIO debug transport components. Graphics is required;
the collector uses Panel and the transport package. Run setup again to modify the component selection or repair
the installation. See the [guest guide](docs/virtio-socket-guest.md) for unattended setup and maintenance.

Panel Settings and the browser workbench offer System, English, and Simplified Chinese language preferences.
Changes take effect immediately and are remembered for the next launch.

## Building

Build on Linux with the repository's Nix development shell. `flake.nix` selects the tools, including Node, Yarn,
Rust and Python with `jsonschema`; `flake.lock` pins their versions.

```sh
export VENERA_KMD_SIGN_PFX=/absolute/path/to/existing-test-signing.pfx
nix develop -c scripts/build
```

The KMD uses an existing code-signing certificate in an empty-password PFX for Windows test-signing mode.
Set `VENERA_RELEASE=ON` for a release build; the default is `OFF`.

| Target | Result |
| --- | --- |
| `all` (default) | Installer, ISO and browser workbench |
| `installer` | Windows components and release packages |
| `workbench` | Release host and browser assets |
| `check` | Rust, generated protocol, schema, deployment and frontend checks |

```sh
nix develop -c scripts/build workbench
nix develop -c scripts/build check
scripts/build --help
```

Installer builds prepare the WDK/SDK headers, official VirtIO socket driver/provider package, Mesa drivers, KMD and main CMake
targets. `build/release/` contains `venera-setup-<version>.exe`, `venera-viosock-0.1.302-x64.msi`, the release ISO, VirtIO socket license materials and
`nlohmann-json-LICENSE.txt`. The version comes from `build/win/setup/version.txt`; the unversioned installer is
`build/win/setup/venera-setup.exe`. Mesa and the UMDs build for both x86_64 and i686.

The workbench produces `build/debug-channel/release/venera-debug-host` and `debug-channel/web/dist`.
Cargo downloads use `build/cargo-home` and build output uses `build/debug-channel`; existing `CARGO_HOME` and
`CARGO_TARGET_DIR` settings take precedence for the host build and checks.
See [host deployment](docs/virtio-socket-host.md) and the [guest build guide](docs/virtio-socket-guest.md)
for deployment and package configuration. Component build details live in
[`icd/build.sh`](icd/build.sh), [`kmd/CMakeLists.txt`](kmd/CMakeLists.txt) and [`CMakeLists.txt`](CMakeLists.txt).

For testing, make `build/` visible in the guest and run this from an elevated PowerShell in `build\win\tests\win`; it
runs the installer silently and sets the drivers' logging up. Its top comment covers the other actions.

```
powershell -ExecutionPolicy Bypass -File .\venera-test.ps1 Install
```

## Status

Work in progress. GravityMark's D3D12, OpenGL and Vulkan benchmarks work, D3D11 lacks a rasterization feature in DXVK. WebGL examples in Edge browser should work. UI should be flawless most of the time (unless you are using spice display).

We have already done tests on AMD iGPU, AMD dGPU, intel iGPU, Nvidia dGPU. NVIDIA dGPU hosts need [host patches](docs/compatibility/hardware/nvidia.md).
See [#7](https://github.com/Aleksanaa/Venera/issues/7) for known problems.

3DMark Steal Nomad Light benchmark (D3D12) shows score of 6500. Bare metal Windows11 on Strix Halo should show 9000~10000.
 
## Thanks

- **[yttrium](https://github.com/arehnman/yttrium-virtio-gpu)** by arehnman: the WDDM kernel driver for
  virtio-gpu, the Mesa fork that runs Venus on Windows, the resolution service, and QEMU and virglrenderer fixes for
  Windows guests. Our kernel driver and Vulkan/OpenGL drivers are yttrium's, built here with a few patches.
- **[DXVK](https://github.com/doitsujin/dxvk)** by Philip Rebohle and contributors: all of D3D10/11 here is DXVK.
- **[vkd3d-proton](https://github.com/HansKristian-Work/vkd3d-proton)** by Hans-Kristian Arntzen and contributors:
  all of D3D12 here is vkd3d-proton.

Also Mesa (Venus, zink), virglrenderer and QEMU, which do the work on both sides of the virtio-gpu link.
