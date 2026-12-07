# Making the 3D Waftling look and move better

Question: what makes small procedural three.js characters look like polished vinyl toys and move with appeal, and which tools help an agent get there?

Researched 2026-12-06 against three 0.180 (the version in `package.json`), with the HyperFrames workspace notes (`hyperframes/.claude/skills/hyperframes/references/types/character.md`, `types/3d.md`, `motion.md`, `references/explainers/motion-and-easing.md`, `references/tools/blender-mcp.md`, `references/tools/react-three-rapier.md`) and web sources below.

**Short answer:** keep building the characters in code with three.js. The biggest gains come from five things: a ground shadow, shade baked into creases, tone mapping that keeps pastels true, a mood change that plays out instead of snapping, and parts that move one after another. The code in `src/lib/waftling/` now does all of these. Next steps are one shared renderer for many faces and a soft-gummy light term.

## How it is built

The Waftling is built in three.js at runtime, with no model files. `toy3d.ts` bends a sphere into each body, places eyes, mouths and hats on its surface with raycasts, and lights it. `physics.ts` holds the springs every renderer shares (flat SVG and 3D). That keeps the recipe system (any body with any face and extra) and adds almost nothing to the download.

## Look: what is in place

| Change                                                                                                                               | Why                                                                                               | Source                                                                                                                                                         |
| ------------------------------------------------------------------------------------------------------------------------------------ | ------------------------------------------------------------------------------------------------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Blob contact shadow that shrinks and fades in the air                                                                                | Contact sells that it stands on something; real shadow maps cost a depth pass a frame             | HyperFrames `types/character.md`, `types/3d.md`                                                                                                                |
| Baked occlusion in the vertex colours (each part counts as a sphere that occludes about (r/d)² toward the normal, plus a floor term) | Soft creases under hats and around eyes, at no cost per frame; replaced the live shadow map       | [vertex AO thread](https://discourse.threejs.org/t/how-would-i-begin-to-bake-lighting-ao-into-vertex-color-data/48689)                                         |
| `NeutralToneMapping` instead of ACES                                                                                                 | ACES darkened and shifted the pastels; Khronos PBR Neutral keeps base colours close to the swatch | [tone mapping overview](https://discourse.threejs.org/t/tone-mapping-overview/75204), [model-viewer comparison](https://modelviewer.dev/examples/tone-mapping) |
| `RoomEnvironment` reflections at `environmentIntensity` 0.5                                                                          | Clearcoat picks up soft window strips like a vinyl toy                                            | HyperFrames `types/3d.md` (environment about 0.5)                                                                                                              |
| Fresnel rim in the emissive term (`pow(1 - N·V, 3) × 0.4`)                                                                           | A thin bright edge separates the toy from its sky                                                 | [fresnel thread](https://discourse.threejs.org/t/fresnel-shader-or-similar-effect/9997)                                                                        |
| Catch lights with `toneMapped: false`                                                                                                | Eye glints stay pure white at 60 px                                                               | Eye-shine practice ([80.lv](https://80.lv/articles/artist-shows-how-to-create-an-eye-shine-effect-that-tracks-the-camera))                                     |
| Mini-character proportions: eyes 1.3× larger, set wide and below the middle, mouth tucked under                                      | Big low eyes read young and cute                                                                  | Character design convention                                                                                                                                    |

## Motion: what is in place

| Change                                                                              | Values                                                                                                |
| ----------------------------------------------------------------------------------- | ----------------------------------------------------------------------------------------------------- |
| Mood change is a take: squash and blink, the new face swaps while the eyes are shut | Blink shuts in 0.06 s, opens in 0.14 s; face swaps at 0.06 s                                          |
| Eyes lead, body follows                                                             | Eyes move first; head tilt toward the look (6°); body yaw on a slower spring                          |
| Hang time at the top of a hop                                                       | Gravity 800 instead of 1500 while vertical speed is under 140                                         |
| Rebound after a landing                                                             | `rebound` per feel: calm 0, smooth 0.1, bouncy 0.24 of the impact speed, only above 280               |
| Gummy base on landing                                                               | Base widens by `(sx − 1) × 1.1 × (1 − 0.6h)²` in the vertex shader                                    |
| Idle fidgets on a timer, never the same twice in a row                              | Every 4–9 s after 2 s idle: glance, wiggle, stretch; playful adds hop and a spin on the spot          |
| Excited shiver                                                                      | 12 Hz, 1.2 % vertical scale                                                                           |
| Poke squish where the finger lands                                                  | Gaussian dent along the normal (normals tilted to match, or light hides it), kicked spring k 160, d 7 |

## Next, ranked by payoff for the cost

1. **One shared `WebGLRenderer` for every face on screen**, drawing each into its own scissor rectangle. Browsers cap WebGL contexts (each `ToyRig` makes one today), and one renderer compiles each shader and the environment map once. ([three.js manual: multiple scenes](https://threejs.org/manual/en/multiple-scenes.html))
2. **Soft-gummy light**: wrap diffuse `(N·L + 0.4) / 1.4` plus the back-light term from three's `SubsurfaceScatteringShader` (distortion 0.1, power 2, scale 10), patched into `lights_fragment_end`. Avoid `transmission`: it renders the scene again into a target every frame.
3. **A custom studio environment**: a few emissive panels (overhead softbox, warm key strip, cool rim strip) baked once with `PMREMGenerator.fromScene`, turned with `scene.environmentRotation`.
4. **Second-order dynamics for every follower** (t3ssel8r): one helper with frequency f, damping ζ and response r replaces the hand-tuned springs, and r < 0 gives anticipation for free.
   `k1 = ζ/(πf)`, `k2 = 1/(2πf)²`, `k3 = rζ/(2πf)`; per step `y += T·yd`, `yd += T·(x + k3·xd − y − k1·yd) / max(k2, T²/2 + T·k1/2, T·k1)`. Existing springs map as k = (2πf)², d = 4πζf. ([video](https://www.youtube.com/watch?v=KPoeNZZ6H4s), [Godot port](https://github.com/Kibibibit/godot-second-order-dynamics/blob/main/second_order_dynamics.gd), [The Orange Duck: spring roll call](https://theorangeduck.com/page/spring-roll-call))
5. **Inertial lag in the shader**: follow the body's position with a second-order follower and offset vertices by `(follower − body) × h²`, so the top lags behind every move.
6. **Tiny feet and nub arms**: they open up much more acting (waving, holding the file it sends).

## Tools

| Tool                                                                                      | Verdict                                                                                                          |
| ----------------------------------------------------------------------------------------- | ---------------------------------------------------------------------------------------------------------------- |
| [CloudAI-X threejs-skills](https://github.com/cloudai-x/threejs-skills) (MIT)             | Try: 13 substantive agent skills (lighting, shaders, procedural motion, performance); thin on cute art direction |
| [three.js `llms.txt`](https://threejs.org/docs/llms.txt)                                  | Use as a primer; search `llms-full.txt` rather than loading it                                                   |
| [threejs-devtools-mcp](https://github.com/DmitriyGolub/threejs-devtools-mcp) (MIT, young) | Try: lets an agent inspect the live scene and take screenshots, the loop that matters most                       |
| [MCP for Blender](https://github.com/ahujasid/mcp-for-blender)                            | Only if we move to modelled parts; HyperFrames rates it good at modelling, weak at animation                     |
| pmndrs/postprocessing, three-custom-shader-material, maath                                | Not needed yet; the rim and dent are a few lines of `onBeforeCompile`                                            |
| WebGPU / TSL                                                                              | Skip on phones for now                                                                                           |
| AI 3D generators (Meshy, Tripo)                                                           | Skip for the real characters: parts don't mix, and free tiers restrict licences                                  |

What helps an agent most is seeing its own output: a scratch page that renders every preset, and frame strips through each motion. Art direction works when it becomes numbers (proportions, colours, light angles), not adjectives.

## Not checked

- No measurements on a real low-end phone; the costs above come from reading three's renderer code.
- The second-order formula is checked in two open-source ports, not in the original video.
- Most timing values are tuned by eye; sources give few numbers for hang time, rebound or fidget rates.
