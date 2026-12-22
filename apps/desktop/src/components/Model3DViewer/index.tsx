import { useCallback, useEffect, useRef, useState } from "react";
import type * as ThreeNamespace from "three";
import { Button } from "../Button";
import styles from "./index.module.scss";

type ModelFormat = "glb" | "gltf" | "stl" | "obj";

function detectModelFormat(filename: string, media_type?: string | null): ModelFormat {
  const clean = filename.split(/[?#]/, 1)[0] ?? filename;
  if (/\.glb$/i.test(clean) || media_type?.startsWith("model/gltf-binary")) return "glb";
  if (/\.gltf$/i.test(clean) || media_type?.startsWith("model/gltf+json")) return "gltf";
  if (/\.obj$/i.test(clean) || media_type?.startsWith("model/obj")) return "obj";
  return "stl";
}

function decodeBase64ToArrayBuffer(base64: string): ArrayBuffer {
  const binary = atob(base64);
  const bytes = new Uint8Array(binary.length);
  for (let index = 0; index < binary.length; index += 1) {
    bytes[index] = binary.charCodeAt(index);
  }
  return bytes.buffer;
}

function setObjectWireframe(root: ThreeNamespace.Object3D | null, enabled: boolean): void {
  if (!root) return;
  root.traverse((child) => {
    const mesh = child as ThreeNamespace.Mesh;
    if (!mesh.isMesh || !mesh.material) return;
    const materials = Array.isArray(mesh.material) ? mesh.material : [mesh.material];
    for (const mat of materials) {
      if ("wireframe" in mat) {
        (mat as ThreeNamespace.MeshStandardMaterial).wireframe = enabled;
      }
    }
  });
}

function disposeObjectTree(root: ThreeNamespace.Object3D): void {
  const geometries = new Set<ThreeNamespace.BufferGeometry>();
  const materials = new Set<ThreeNamespace.Material>();
  const textures = new Set<ThreeNamespace.Texture>();

  root.traverse((child) => {
    const mesh = child as ThreeNamespace.Mesh;
    if (!mesh.isMesh) return;
    if (mesh.geometry) geometries.add(mesh.geometry);
    if (mesh.material) {
      const list = Array.isArray(mesh.material) ? mesh.material : [mesh.material];
      for (const mat of list) {
        materials.add(mat);
        for (const value of Object.values(mat as unknown as Record<string, unknown>)) {
          if (value && typeof value === "object" && (value as ThreeNamespace.Texture).isTexture) {
            textures.add(value as ThreeNamespace.Texture);
          }
        }
      }
    }
  });

  for (const texture of textures) texture.dispose();
  for (const material of materials) material.dispose();
  for (const geometry of geometries) geometry.dispose();
}

function countTriangles(root: ThreeNamespace.Object3D): { triangles: number; meshes: number } {
  let triangles = 0;
  let meshes = 0;
  root.traverse((child) => {
    const mesh = child as ThreeNamespace.Mesh;
    if (!mesh.isMesh || !mesh.geometry) return;
    meshes += 1;
    if (mesh.geometry.index) {
      triangles += Math.floor(mesh.geometry.index.count / 3);
    } else {
      const position = mesh.geometry.getAttribute("position");
      if (position) triangles += Math.floor(position.count / 3);
    }
  });
  return { triangles, meshes };
}

function formatDimension(value: number): string {
  if (!Number.isFinite(value)) return "0";
  if (Math.abs(value) >= 10) return value.toFixed(1);
  if (Math.abs(value) >= 0.1) return value.toFixed(2);
  return value.toFixed(3);
}

export function Model3DViewer(props: Readonly<{
  filename: string;
  text?: string | null;
  base64?: string | null;
  media_type?: string | null;
}>) {
  const mount_ref = useRef<HTMLDivElement>(null);
  const renderer_ref = useRef<ThreeNamespace.WebGLRenderer | null>(null);
  const model_root_ref = useRef<ThreeNamespace.Object3D | null>(null);
  const render_now_ref = useRef<(() => void) | null>(null);
  const reset_view_ref = useRef<(() => void) | null>(null);
  const sync_loop_ref = useRef<(() => void) | null>(null);
  const wireframe_ref = useRef(false);
  const auto_rotate_ref = useRef(false);

  const [wireframe, setWireframe] = useState(false);
  const [auto_rotate, setAutoRotate] = useState(false);
  const [hud, setHud] = useState("加载 3D 模型…");
  const [error, setError] = useState<string | null>(null);

  wireframe_ref.current = wireframe;
  auto_rotate_ref.current = auto_rotate;

  useEffect(() => {
    setObjectWireframe(model_root_ref.current, wireframe);
    render_now_ref.current?.();
  }, [wireframe]);

  useEffect(() => {
    sync_loop_ref.current?.();
  }, [auto_rotate]);

  useEffect(() => {
    const host = mount_ref.current;
    if (!host) return;
    if (!props.text && !props.base64) {
      setError("模型内容为空，无法渲染。");
      return;
    }

    setError(null);
    setHud("加载 3D 模型…");
    let disposed = false;
    let cleanup_scene: (() => void) | null = null;

    const format = detectModelFormat(props.filename, props.media_type);

    void (async () => {
      const THREE = await import("three");
      if (disposed || !mount_ref.current) return;

      let root_object: ThreeNamespace.Object3D;
      let animations: ThreeNamespace.AnimationClip[] = [];

      if (format === "glb" || format === "gltf") {
        const { GLTFLoader } = await import("three/examples/jsm/loaders/GLTFLoader");
        const loader = new GLTFLoader();
        const input: ArrayBuffer | string = format === "glb"
          ? decodeBase64ToArrayBuffer(props.base64 ?? "")
          : (props.text ?? new TextDecoder("utf-8").decode(decodeBase64ToArrayBuffer(props.base64 ?? "")));
        const gltf = await new Promise<import("three/examples/jsm/loaders/GLTFLoader").GLTF>((resolve, reject) => {
          loader.parse(input, "", resolve, (failure) => reject(failure));
        });
        root_object = gltf.scene || gltf.scenes[0] || new THREE.Group();
        animations = gltf.animations ?? [];
      } else if (format === "obj") {
        const { OBJLoader } = await import("three/examples/jsm/loaders/OBJLoader");
        const loader = new OBJLoader();
        const source_text = props.text
          ?? (props.base64 ? new TextDecoder("utf-8").decode(decodeBase64ToArrayBuffer(props.base64)) : "");
        const group = loader.parse(source_text);
        const default_material = new THREE.MeshStandardMaterial({
          color: 0x6b88b8,
          metalness: 0.25,
          roughness: 0.45,
          side: THREE.DoubleSide,
        });
        group.traverse((child) => {
          const mesh = child as ThreeNamespace.Mesh;
          if (!mesh.isMesh) return;
          if (mesh.geometry && !mesh.geometry.getAttribute("normal")) {
            mesh.geometry.computeVertexNormals();
          }
          mesh.material = default_material;
        });
        root_object = group;
      } else {
        const { STLLoader } = await import("three/examples/jsm/loaders/STLLoader");
        const loader = new STLLoader();
        const input: ArrayBuffer | string = props.base64
          ? decodeBase64ToArrayBuffer(props.base64)
          : (props.text ?? "");
        const geometry = loader.parse(input);
        if (!geometry.getAttribute("normal")) {
          geometry.computeVertexNormals();
        }
        const material = new THREE.MeshStandardMaterial({
          color: 0x6b88b8,
          metalness: 0.25,
          roughness: 0.45,
          side: THREE.DoubleSide,
        });
        root_object = new THREE.Mesh(geometry, material);
      }

      if (disposed || !mount_ref.current) {
        disposeObjectTree(root_object);
        return;
      }

      root_object.updateMatrixWorld(true);
      const { triangles, meshes } = countTriangles(root_object);
      const bbox = new THREE.Box3().setFromObject(root_object);
      if (bbox.isEmpty() || triangles <= 0) {
        disposeObjectTree(root_object);
        setError("未解析到有效 3D 几何体（支持 Binary/ASCII STL、OBJ、GLB、GLTF 格式）。");
        return;
      }

      const size = new THREE.Vector3();
      const center = new THREE.Vector3();
      bbox.getSize(size);
      bbox.getCenter(center);

      const pivot = new THREE.Group();
      root_object.position.sub(center);
      pivot.add(root_object);
      setObjectWireframe(root_object, wireframe_ref.current);
      model_root_ref.current = root_object;

      const format_label = format.toUpperCase();
      const anim_hint = animations.length > 0 ? ` | 动画：${animations.length}` : "";
      const mesh_hint = meshes > 1 ? ` | 网格：${meshes}` : "";
      setHud(
        `${format_label} | 尺寸：${formatDimension(size.x)} × ${formatDimension(size.y)} × ${formatDimension(size.z)} | 三角面：${triangles.toLocaleString()}${mesh_hint}${anim_hint}`,
      );

      const radius = Math.max(size.length() * 0.5, 0.001);
      const scene = new THREE.Scene();
      scene.add(pivot);

      const camera = new THREE.PerspectiveCamera(
        42,
        Math.max(host.clientWidth, 1) / Math.max(host.clientHeight, 1),
        Math.max(radius / 500, 0.0001),
        Math.max(radius * 200, 100),
      );

      const renderer = new THREE.WebGLRenderer({
        antialias: true,
        alpha: true,
        preserveDrawingBuffer: true,
      });
      renderer.setPixelRatio(Math.min(window.devicePixelRatio || 1, 2));
      renderer.setSize(Math.max(host.clientWidth, 240), Math.max(host.clientHeight, 200));
      renderer.outputEncoding = THREE.sRGBEncoding;
      renderer.toneMapping = THREE.ACESFilmicToneMapping;
      renderer.toneMappingExposure = 1.05;
      host.textContent = "";
      host.appendChild(renderer.domElement);
      renderer_ref.current = renderer;

      const hemi = new THREE.HemisphereLight(0xf8fafc, 0x475569, 0.85);
      const key_light = new THREE.DirectionalLight(0xffffff, 0.95);
      key_light.position.set(radius * 2, radius * 2.8, radius * 2.2);
      const fill_light = new THREE.DirectionalLight(0xdbeafe, 0.5);
      fill_light.position.set(-radius * 2, -radius * 1.2, -radius * 1.8);
      scene.add(hemi, key_light, fill_light);

      const grid_size = Math.max(size.x, size.z, radius) * 2.4;
      const grid = new THREE.GridHelper(grid_size, 12, 0x94a3b8, 0x64748b);
      grid.position.y = -size.y * 0.5;
      const grid_materials = Array.isArray(grid.material) ? grid.material : [grid.material];
      for (const mat of grid_materials) {
        mat.transparent = true;
        mat.opacity = 0.22;
      }
      scene.add(grid);

      let mixer: ThreeNamespace.AnimationMixer | null = null;
      if (animations.length > 0) {
        mixer = new THREE.AnimationMixer(root_object);
        for (const clip of animations) {
          mixer.clipAction(clip).play();
        }
      }

      const default_yaw = 0.65;
      const default_pitch = 0.42;
      const default_dist = radius * 2.8;
      let yaw = default_yaw;
      let pitch = default_pitch;
      let dist = default_dist;
      const target = new THREE.Vector3(0, 0, 0);

      const renderFrame = () => {
        camera.position.set(
          target.x + dist * Math.cos(pitch) * Math.sin(yaw),
          target.y + dist * Math.sin(pitch),
          target.z + dist * Math.cos(pitch) * Math.cos(yaw),
        );
        camera.lookAt(target);
        renderer.render(scene, camera);
      };
      render_now_ref.current = renderFrame;
      reset_view_ref.current = () => {
        yaw = default_yaw;
        pitch = default_pitch;
        dist = default_dist;
        target.set(0, 0, 0);
        renderFrame();
      };
      renderFrame();

      let raf_id: number | null = null;
      let last_time = performance.now();
      const tick = (now: number) => {
        raf_id = null;
        if (disposed) return;
        const dt = Math.min((now - last_time) / 1000, 0.1);
        last_time = now;
        if (auto_rotate_ref.current) {
          yaw += dt * 0.65;
        }
        if (mixer) {
          mixer.update(dt);
        }
        renderFrame();
        if (auto_rotate_ref.current || mixer) {
          raf_id = window.requestAnimationFrame(tick);
        }
      };
      const syncLoop = () => {
        if (disposed) return;
        if ((auto_rotate_ref.current || mixer) && raf_id === null) {
          last_time = performance.now();
          raf_id = window.requestAnimationFrame(tick);
        } else if (!auto_rotate_ref.current && !mixer && raf_id !== null) {
          window.cancelAnimationFrame(raf_id);
          raf_id = null;
        }
      };
      sync_loop_ref.current = syncLoop;
      syncLoop();

      let drag_mode: "none" | "orbit" | "pan" = "none";
      let last_x = 0;
      let last_y = 0;
      const onDown = (event: PointerEvent) => {
        drag_mode = event.button === 2 || event.shiftKey ? "pan" : "orbit";
        last_x = event.clientX;
        last_y = event.clientY;
      };
      const onMove = (event: PointerEvent) => {
        if (drag_mode === "none") return;
        const dx = event.clientX - last_x;
        const dy = event.clientY - last_y;
        last_x = event.clientX;
        last_y = event.clientY;
        if (drag_mode === "orbit") {
          yaw -= dx * 0.01;
          pitch = Math.max(-1.48, Math.min(1.48, pitch + dy * 0.01));
        } else {
          const pan_scale = dist * 0.0018;
          const right = new THREE.Vector3(Math.cos(yaw), 0, -Math.sin(yaw));
          const up = new THREE.Vector3(0, 1, 0);
          target.addScaledVector(right, -dx * pan_scale);
          target.addScaledVector(up, dy * pan_scale);
        }
        renderFrame();
      };
      const onUp = () => {
        drag_mode = "none";
      };
      const onContextMenu = (event: MouseEvent) => {
        event.preventDefault();
      };
      const onWheel = (event: WheelEvent) => {
        event.preventDefault();
        dist = Math.max(radius * 0.4, Math.min(radius * 12, dist * (event.deltaY > 0 ? 1.1 : 0.9)));
        renderFrame();
      };

      renderer.domElement.addEventListener("pointerdown", onDown);
      renderer.domElement.addEventListener("contextmenu", onContextMenu);
      window.addEventListener("pointermove", onMove);
      window.addEventListener("pointerup", onUp);
      renderer.domElement.addEventListener("wheel", onWheel, { passive: false });

      const observer = new ResizeObserver(() => {
        const width = Math.max(host.clientWidth, 1);
        const height = Math.max(host.clientHeight, 1);
        camera.aspect = width / height;
        camera.updateProjectionMatrix();
        renderer.setSize(width, height);
        renderFrame();
      });
      observer.observe(host);

      cleanup_scene = () => {
        if (raf_id !== null) window.cancelAnimationFrame(raf_id);
        observer.disconnect();
        renderer.domElement.removeEventListener("pointerdown", onDown);
        renderer.domElement.removeEventListener("contextmenu", onContextMenu);
        window.removeEventListener("pointermove", onMove);
        window.removeEventListener("pointerup", onUp);
        renderer.domElement.removeEventListener("wheel", onWheel);
        mixer?.stopAllAction();
        grid.geometry.dispose();
        for (const mat of grid_materials) mat.dispose();
        disposeObjectTree(root_object);
        renderer.dispose();
        renderer_ref.current = null;
        model_root_ref.current = null;
        render_now_ref.current = null;
        reset_view_ref.current = null;
        sync_loop_ref.current = null;
      };
    })().catch((failure: unknown) => {
      if (!disposed) {
        const message = failure instanceof Error && failure.message ? `（${failure.message}）` : "";
        setError(`无法解析或渲染该 3D 模型${message}。`);
      }
    });

    return () => {
      disposed = true;
      cleanup_scene?.();
    };
  }, [props.text, props.base64, props.filename, props.media_type]);

  const exportPng = useCallback(() => {
    const renderer = renderer_ref.current;
    if (!renderer) return;
    render_now_ref.current?.();
    const url = renderer.domElement.toDataURL("image/png");
    const anchor = document.createElement("a");
    anchor.href = url;
    anchor.download = `${props.filename.replace(/\.[^.]+$/, "")}.png`;
    document.body.appendChild(anchor);
    anchor.click();
    anchor.remove();
  }, [props.filename]);

  return (
    <div className={styles.root}>
      <div className={styles.bar}>
        <span className={styles.hud} title={hud}>{hud}</span>
        <div className={styles.actions}>
          <Button
            aria-pressed={auto_rotate}
            onClick={() => setAutoRotate((value) => !value)}
            size="small"
            variant={auto_rotate ? "outlined" : "text"}
          >
            {auto_rotate ? "停止旋转" : "自动旋转"}
          </Button>
          <Button
            aria-pressed={wireframe}
            onClick={() => setWireframe((value) => !value)}
            size="small"
            variant={wireframe ? "outlined" : "text"}
          >
            {wireframe ? "实体模式" : "线框模式"}
          </Button>
          <Button onClick={() => reset_view_ref.current?.()} size="small" variant="text">
            重置视角
          </Button>
          <Button onClick={exportPng} size="small" variant="text">
            导出 PNG
          </Button>
        </div>
      </div>
      {error ? (
        <p className={styles.error}>{error}</p>
      ) : (
        <div
          className={styles.canvas_host}
          ref={mount_ref}
          title="左键拖动旋转 · 右键或 Shift+拖动平移 · 滚轮缩放"
        />
      )}
    </div>
  );
}
