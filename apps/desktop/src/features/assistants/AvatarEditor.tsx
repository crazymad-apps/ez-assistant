import { useEffect, useRef, useState } from 'react';
import type { AssistantSnapshot } from '@ez-assistant/protocol';
import { Button } from '../../components/Button';
import { Dialog } from '../../components/Dialog';
import { Icon } from '../../components/Icon';
import { Avatar } from './AssistantList';
import styles from './assistant.module.scss';

export function AvatarEditor(props: {
  name: string;
  item?: AssistantSnapshot;
  value: Blob | null | undefined;
  on_change(value: Blob | null): void;
}) {
  const input = useRef<HTMLInputElement>(null);
  const [source, setSource] = useState<File | null>(null);
  const [error, setError] = useState('');
  const [preview, setPreview] = useState('');
  useEffect(() => {
    if (!props.value) {
      setPreview('');
      return;
    }
    const url = URL.createObjectURL(props.value);
    setPreview(url);
    return () => URL.revokeObjectURL(url);
  }, [props.value]);
  function pick(file?: File) {
    if (!file) return;
    if (!['image/jpeg', 'image/png', 'image/webp'].includes(file.type) || file.size > 5 * 1024 * 1024) {
      setError('请选择 5 MB 以内的 PNG、JPEG 或 WebP 图片。');
      return;
    }
    setError('');
    setSource(file);
  }
  return (
    <div className={styles.avatar_editor}>
      <button
        type="button"
        className={styles.avatar_picker}
        title="更换头像"
        aria-label="选择助理头像"
        onClick={() => input.current?.click()}
        onDragOver={(e) => e.preventDefault()}
        onDrop={(e) => {
          e.preventDefault();
          pick(e.dataTransfer.files[0]);
        }}
      >
        {props.value && preview ? (
          <img src={preview} alt="新头像" />
        ) : (
          <Avatar
            item={{
              name: props.name,
              assistant_id: props.item?.assistant_id ?? '',
              avatar_hash: props.value === null ? null : (props.item?.avatar_hash ?? null),
            }}
          />
        )}
        <span className={styles.avatar_badge} aria-hidden="true"><Icon name="edit" size={12} /></span>
      </button>
      <input
        ref={input}
        hidden
        type="file"
        accept="image/png,image/jpeg,image/webp"
        onChange={(e) => {
          pick(e.target.files?.[0]);
          e.target.value = '';
        }}
      />
      {(props.value || (props.value === undefined && props.item?.avatar_hash)) && (
        <Button size="small" variant="text" onClick={() => props.on_change(null)}>
          移除
        </Button>
      )}
      {error && <small role="alert">{error}</small>}
      {source && (
        <Crop
          file={source}
          close={() => setSource(null)}
          use={(blob) => {
            props.on_change(blob);
            setSource(null);
          }}
        />
      )}
    </div>
  );
}
function Crop({ file, close, use }: { file: File; close(): void; use(blob: Blob): void }) {
  const canvas = useRef<HTMLCanvasElement>(null);
  const [image, setImage] = useState<HTMLImageElement | null>(null);
  const [zoom, setZoom] = useState(1);
  const [offset, setOffset] = useState({ x: 0, y: 0 });
  const [error, setError] = useState('');
  const pointer = useRef<{ x: number; y: number } | null>(null);
  useEffect(() => {
    const url = URL.createObjectURL(file);
    const img = new Image();
    img.onload = () => setImage(img);
    img.onerror = () => setError('无法读取图片，请重新选择。');
    img.src = url;
    return () => {
      img.onload = null;
      img.onerror = null;
      URL.revokeObjectURL(url);
    };
  }, [file]);
  const scale = image ? (256 / Math.min(image.width, image.height)) * zoom : 1;
  const limit = (n: number, max: number) => Math.min(max, Math.max(-max, n));
  const x = limit(offset.x, ((image?.width ?? 256) * scale - 256) / 2);
  const y = limit(offset.y, ((image?.height ?? 256) * scale - 256) / 2);
  const move = (dx: number, dy: number) => setOffset({ x: x + dx, y: y + dy });
  useEffect(() => {
    if (!image) return;
    const ctx = canvas.current?.getContext('2d');
    ctx?.clearRect(0, 0, 256, 256);
    ctx?.drawImage(
      image,
      128 - (image.width * scale) / 2 + x,
      128 - (image.height * scale) / 2 + y,
      image.width * scale,
      image.height * scale,
    );
  }, [image, scale, x, y]);
  return (
    <Dialog
      aria_label="裁剪头像"
      backdrop_class_name={styles.backdrop}
      dialog_class_name={styles.dialog}
      on_close={close}
    >
      <h2>裁剪头像</h2>
      <div className={styles.crop}>
        <canvas
          ref={canvas}
          width={256}
          height={256}
          tabIndex={0}
          aria-label="拖动或按方向键移动，加减号缩放"
          onPointerDown={(e) => {
            e.currentTarget.setPointerCapture(e.pointerId);
            pointer.current = { x: e.clientX, y: e.clientY };
          }}
          onPointerMove={(e) => {
            if (!pointer.current) return;
            const ratio = 256 / e.currentTarget.clientWidth;
            move((e.clientX - pointer.current.x) * ratio, (e.clientY - pointer.current.y) * ratio);
            pointer.current = { x: e.clientX, y: e.clientY };
          }}
          onLostPointerCapture={() => {
            pointer.current = null;
          }}
          onKeyDown={(e) => {
            const delta: Record<string, [number, number]> = {
              ArrowLeft: [-4, 0],
              ArrowRight: [4, 0],
              ArrowUp: [0, -4],
              ArrowDown: [0, 4],
            };
            if (delta[e.key]) {
              e.preventDefault();
              move(...delta[e.key]);
            }
            if (['+', '=', '-'].includes(e.key))
              setZoom((v) => Math.max(1, Math.min(4, v + (e.key === '-' ? -0.1 : 0.1))));
          }}
        />
      </div>
      <label>
        缩放
        <input type="range" min="1" max="4" step=".05" value={zoom} onChange={(e) => setZoom(Number(e.target.value))} />
      </label>
      {error && <p role="alert">{error}</p>}
      <footer>
        <Button onClick={close}>取消</Button>
        <Button
          variant="primary"
          disabled={!image}
          onClick={() => canvas.current?.toBlob((blob) => (blob ? use(blob) : setError('无法生成头像。')), 'image/png')}
        >
          使用
        </Button>
      </footer>
    </Dialog>
  );
}
