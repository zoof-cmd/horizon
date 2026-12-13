# Showing the local body in the world pass

`camera_detached` lets a client mod ask the world renderer to treat the local camera as detached,
so the ordinary player body can be drawn in first person. It controls the world-rendering
interpretation of Minecraft's `Camera.isDetached`; it is not a camera movement API. Native and wasm
mods can listen to the hook.

NeoForge has no corresponding detached-camera event, and Fabric has no direct equivalent of this
Horizon hook: a port that changes `Camera.isDetached` through a mixin can use this listener instead.

## Opt in for a frame

In a client mod's `Hooks` implementation, set `detached` when the effect is wanted. This example
opts in whenever the hook is asked:

```rust,ignore
use mod_api::{CameraDetachedEvent, ClientHost, Hooks};

#[derive(Default)]
struct Mod;

#[mod_api::horizon_mod]
impl Hooks for Mod {
    fn camera_detached(&self, _host: &dyn ClientHost, event: &mut CameraDetachedEvent) {
        if !event.vanilla {
            event.detached = true;
        }
    }
}
```

The hook runs once per eligible frame. `vanilla` is the original camera state and `detached` starts
with that value. The final result is `vanilla || detached`: the hook can turn `false` into `true`,
but cannot make an already detached vanilla camera attached. The result admits the local body to
the normal world pass and changes the shader's first-person camera flag.

It **does not move the camera** or change hands, the HUD or scope rendering. In particular the
normal model may obscure the view; this hook does not hide the head or adjust the viewpoint. It is
not asked while sleeping, spectating, viewing through a spectated camera or using studio freecam.
When this path already admits the body, `render_first_person_body` is not called for a second body
pass. For a separately controlled first-person body, including hidden parts and offsets, see the
[first-person body example](../wasm-mods.md#smoke-test-a-local-first-person-body).
