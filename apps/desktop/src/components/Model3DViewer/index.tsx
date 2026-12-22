import { useEffect, useRef, useState } from "react";
import type * as ThreeNamespace from "three";
import { Button } from "../Button";
import styles from "./index.module.scss";

function parseAsciiStl(text: string): Float32Array {
  const verts: number[] = [];
  const regex = /vertex\s+([-+]?\d*\.?\d+(?:[eE][-+]?\d+)?)\s+([-+]?\d*\.?\d+(?:[eE][-+]?\d+)?)\s+([-+]?\d*\.?\d+(?:[eE][-+]?\d+)?)/gi;
  let match: RegExpExecArray | null = null;
  while ((match = regex.exec(text)) !== null) {
    verts.push(Number(match[1]), Number(match[2]), Number(match[3]));
  }
  return new Float32Array(verts);
}

function parseObj(text: string): Float32Array {
  const positions: Array<[number, number, number]> = [];
  const verts: number[] = [];
  for (const raw_line of text.split(/\r?\n/)) {
    const line = raw_line.trim();
    if (line.startsWith("v ")) {
      const parts = line.split(/\s+/);
      if (parts.length >= 4) {
        positions.push([Number(parts[1]), Number(parts[2]), Number(parts[3])]);
      }
    } else if (line.startsWith("f ")) {
      const tokens = line.split(/\s+/).slice(1);
      const indices = tokens
        .map((token) => Number(token.split("/")[0]))
        .filter((idx) => Number.isFinite(idx) && idx !== 0)
        .map((idx) => (idx > 0 ? idx - 1 : positions.length + idx));
      for (let i = 1; i + 1 < indices.length; i += 1) {
        const a = positions[indices[0]!];
        const b = positions[indices[i]!];
        const c = positions[indices[i + 1]!];
        if (a && b && c) {
          verts.push(a[0], a[1], a[2], b[0], b[1], b[2], c[0], c[1], c[2]);
        }
      }
    }
  }
  return new Float32Array(verts);
}

export function Model3DViewer(props: Readonly<{
  text: string;
  filename: string;
}>) {
  const mount_ref = useRef<HTMLDivElement>(null);
  const renderer_ref = useRef<ThreeNamespace.WebGLRenderer | null>(null);
  const [wireframe, setWireframe] = useState(false);
  const [hud, setHud] = useState("加载 3D 模型…");
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    const host = mount_ref.current;
    if (!host) return;
    setError(null);

    const vertices = /\.obj$/i.test(props.filename)
      ? parseObj(props.text)
      : parseAsciiStl(props.text);
    if (vertices.length < 9) {
      setError("未解析到有效 3D 三角面（当前原生查看器支持 ASCII STL 与 OBJ 格式）。");
      return;
    }

    let disposed = false;
    let cleanup_scene: (() => void) | null = null;

    void import("three").then((THREE) => {
      if (disposed || !mount_ref.current) return;
      const geometry = new THREE.BufferGeometry();
      geometry.setAttribute("position", new THREE.BufferAttribute(vertices, 3));
      geometry.computeVertexNormals();
      geometry.computeBoundingBox();

      const bbox = geometry.boundingBox!;
      const size = new THREE.Vector3();
      const center = new THREE.Vector3();
      bbox.getSize(size);
      bbox.getCenter(center);
      geometry.translate(-center.x, -center.y, -center.z);

      setHud(
        `尺寸：${size.x.toFixed(1)} × ${size.y.toFixed(1)} × ${size.z.toFixed(1)} | 三角面：${Math.floor(vertices.length / 9)}`,
      );

      const scene = new THREE.Scene();
      const camera = new THREE.PerspectiveCamera(42, Math.max(host.clientWidth, 1) / Math.max(host.clientHeight, 1), 0.1, 10000);
      const radius = Math.max(size.length() * 0.85, 10);
      let yaw = 0.65;
      let pitch = 0.45;
      let dist = radius * 1.9;

      const renderer = new THREE.WebGLRenderer({ antialias: true, alpha: true, preserveDrawingBuffer: true });
      renderer.setPixelRatio(Math.min(window.devicePixelRatio || 1, 2));
      renderer.setSize(Math.max(host.clientWidth, 240), Math.max(host.clientHeight, 200));
      host.textContent = "";
      host.appendChild(renderer.domElement);
      renderer_ref.current = renderer;

      const material = new THREE.MeshStandardMaterial({
        color: 0x6b88b8,
        metalness: 0.25,
        roughness: 0.45,
        wireframe,
      });
      const mesh = new THREE.Mesh(geometry, material);
      scene.add(mesh);

      const ambient = new THREE.AmbientLight(0xffffff, 0.7);
      const dir1 = new THREE.DirectionalLight(0xffffff, 0.85);
      dir1.position.set(1, 1.5, 1.2);
      const dir2 = new THREE.DirectionalLight(0xdbeafe, 0.45);
      dir2.position.set(-1, -0.8, -1);
      scene.add(ambient, dir1, dir2);

      const renderFrame = () => {
        camera.position.set(
          dist * Math.cos(pitch) * Math.sin(yaw),
          dist * Math.sin(pitch),
          dist * Math.cos(pitch) * Math.cos(yaw),
        );
        camera.lookAt(0, 0, 0);
        renderer.render(scene, camera);
      };
      renderFrame();

      let dragging = false;
      let last_x = 0;
      let last_y = 0;
      const onDown = (e: PointerEvent) => {
        dragging = true;
        last_x = e.clientX;
        last_y = e.clientY;
      };
      const onMove = (e: PointerEvent) => {
        if (!dragging) return;
        yaw -= (e.clientX - last_x) * 0.01;
        pitch = Math.max(-1.45, Math.min(1.45, pitch + (e.clientY - last_y) * 0.01));
        last_x = e.clientX;
        last_y = e.clientY;
        renderFrame();
      };
      const onUp = () => { dragging = false; };
      const onWheel = (e: WheelEvent) => {
        e.preventDefault();
        dist = Math.max(radius * 0.5, Math.min(radius * 6, dist * (e.deltaY > 0 ? 1.1 : 0.9)));
        renderFrame();
      };

      renderer.domElement.addEventListener("pointerdown", onDown);
      window.addEventListener("pointermove", onMove);
      window.addEventListener("pointerup", onUp);
      renderer.domElement.addEventListener("wheel", onWheel, { passive: false });

      const observer = new ResizeObserver(() => {
        const w = Math.max(host.clientWidth, 1);
        const h = Math.max(host.clientHeight, 1);
        camera.aspect = w / h;
        camera.updateProjectionMatrix();
        renderer.setSize(w, h);
        renderFrame();
      });
      observer.observe(host);

      cleanup_scene = () => {
        observer.disconnect();
        renderer.domElement.removeEventListener("pointerdown", onDown);
        window.removeEventListener("pointermove", onMove);
        window.removeEventListener("pointerup", onUp);
        renderer.domElement.removeEventListener("wheel", onWheel);
        geometry.dispose();
        material.dispose();
        renderer.dispose();
        renderer_ref.current = null;
      };
    }).catch(() => {
      if (!disposed) setError("无法加载 3D 渲染引擎。");
    });

    return () => {
      disposed = true;
      cleanup_scene?.();
    };
  }, [props.text, props.filename, wireframe]);

  function exportPng() {
    const renderer = renderer_ref.current;
    if (!renderer) return;
    const url = renderer.domElement.toDataURL("image/png");
    const a = document.createElement("a");
    a.href = url;
    a.download = `${props.filename.replace(/\.[^.]+$/, "")}.png`;
    document.body.appendChild(a);
    a.click();
    a.remove();
  }

  return (
    <div className={styles.root}>
      <div className={styles.bar}>
        <span className={styles.hud}>{hud}</span>
        <div className={styles.actions}>
          <Button
            aria-pressed={wireframe}
            onClick={() => setWireframe((v) => !v)}
            size="small"
            variant={wireframe ? "outlined" : "text"}
          >
            {wireframe ? "实体模式" : "线框模式"}
          </Button>
          <Button onClick={exportPng} size="small" variant="text">
            导出 PNG
          </Button>
        </div>
      </div>
      {error ? (
        <p className={styles.error}>{error}</p>
      ) : (
        <div className={styles.canvas_host} ref={mount_ref} />
      )}
    </div>
  );
}
