export type PickedAppFile = Readonly<{
  name: string;
  size: number;
  type: string;
  content_base64: string;
}>;

const MAX_PICK_FILE_BYTES = 32 * 1024 * 1024;
const MAX_SAVE_FILE_BYTES = 32 * 1024 * 1024;

function bytesToBase64(bytes: Uint8Array): string {
  let binary = "";
  const chunk = 0x8000;
  for (let i = 0; i < bytes.length; i += chunk) {
    binary += String.fromCharCode(...bytes.subarray(i, i + chunk));
  }
  return btoa(binary);
}

function base64ToBytes(b64: string): Uint8Array {
  const binary = atob(b64);
  const bytes = new Uint8Array(binary.length);
  for (let i = 0; i < binary.length; i += 1) {
    bytes[i] = binary.charCodeAt(i);
  }
  return bytes;
}

export async function pickFilesForApp(params: Record<string, unknown>): Promise<{ files: PickedAppFile[] }> {
  const accept = typeof params.accept === "string" ? params.accept : "";
  const multiple = params.multiple !== false;

  const selected = await new Promise<File[]>((resolve) => {
    const input = document.createElement("input");
    input.type = "file";
    input.multiple = multiple;
    if (accept) input.accept = accept;
    input.style.display = "none";
    const cleanup = () => input.remove();
    input.addEventListener("change", () => {
      const files = Array.from(input.files ?? []);
      cleanup();
      resolve(files);
    });
    input.addEventListener("cancel", () => {
      cleanup();
      resolve([]);
    });
    document.body.appendChild(input);
    input.click();
  });

  const out: PickedAppFile[] = [];
  for (const file of selected) {
    if (file.size > MAX_PICK_FILE_BYTES) {
      throw new Error(`文件 ${file.name} 超过 32 MiB 限制`);
    }
    const buf = await file.arrayBuffer();
    out.push({
      name: file.name,
      size: file.size,
      type: file.type || "application/octet-stream",
      content_base64: bytesToBase64(new Uint8Array(buf)),
    });
  }
  return { files: out };
}

export function saveFileFromApp(params: Record<string, unknown>): { saved: boolean; filename: string } {
  const raw_name = typeof params.filename === "string" ? params.filename.trim() : "";
  const filename = raw_name.replace(/[\\/]+/g, "_") || "export.dat";
  const mime = typeof params.mime_type === "string" && params.mime_type.trim()
    ? params.mime_type.trim()
    : "application/octet-stream";

  let blob: Blob;
  if (typeof params.content_base64 === "string" && params.content_base64.length > 0) {
    const bytes = base64ToBytes(params.content_base64);
    if (bytes.byteLength > MAX_SAVE_FILE_BYTES) throw new Error("导出文件超过 32 MiB 限制");
    blob = new Blob([bytes.buffer as ArrayBuffer], { type: mime });
  } else if (typeof params.text === "string") {
    const encoded = new TextEncoder().encode(params.text);
    if (encoded.byteLength > MAX_SAVE_FILE_BYTES) throw new Error("导出文件超过 32 MiB 限制");
    blob = new Blob([encoded], { type: mime });
  } else {
    throw new Error("缺少 content_base64 或 text 导出内容");
  }

  const url = URL.createObjectURL(blob);
  const anchor = document.createElement("a");
  anchor.href = url;
  anchor.download = filename;
  document.body.appendChild(anchor);
  anchor.click();
  anchor.remove();
  setTimeout(() => URL.revokeObjectURL(url), 1000);
  return { saved: true, filename };
}
