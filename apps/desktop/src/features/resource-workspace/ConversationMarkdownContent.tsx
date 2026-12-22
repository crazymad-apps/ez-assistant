import { observer } from "mobx-react-lite";
import { useAppearance } from "../../stores/AppearanceContext";
import { revealFileLabel } from "../../platform/fileManager";
import { useCallback, useState } from "react";
import { MarkdownContent } from "../../components/MarkdownContent";
import { openLocalResourceInSystem, registerLocalFileUri, revealLocalResourceInDirectory } from "../../native-bridge/nativeResource";
import { hostFilePath, hostFileUri } from "../../runtime-client/hostFilePath";
import { useRootStore } from "../../stores/RootStoreContext";
import { createResourceObjectUrl, createSvgObjectUrl, isSvgPreview } from "../../native-bridge/resourceObjectUrl";
import { ContextMenu, type ContextMenuLocation } from "../../components/ContextMenu";

export const ConversationMarkdownContent = observer(function ConversationMarkdownContent(props: Readonly<{ is_streaming?: boolean; text: string }>) {
  const theme = useAppearance().preset;
  const root = useRootStore();
  const session = root.navigation.selected_session_id;
  const draft = root.navigation.selected_draft_key;
  const scope = session ? `session:${session}` : draft ? `draft:${draft}` : null;
  const directory = session ? root.projection.session_views.get(session)?.workspace?.primary_directory : undefined;
  const base = directory ? `${directory.replace(/[/\\]$/, "")}/` : undefined;
  const [menu, setMenu] = useState<{location: ContextMenuLocation; path: string} | null>(null);
  const showError = useCallback((error: unknown) => root.showInteractionError(error instanceof Error ? error.message : "无法读取 Host 文件。"), [root]);
  const loadImage = useCallback(async (reference: string) => {
    const path = hostFilePath(reference, base);
    const preview = await root.files.previewHostFile(path);
    if (preview.kind === "image" && preview.data_base64) {
      return createResourceObjectUrl(preview.data_base64, preview.media_type);
    }
    if (preview.kind === "text" && isSvgPreview(path, preview.text)) {
      return createSvgObjectUrl(preview.text);
    }
    throw new Error("该资源不是可预览图片。");
  }, [root, base]);
  const open = useCallback((reference: string) => {
    if (!scope) return;
    try {
      root.resource_workspace.openHostFile(scope, hostFilePath(reference, base));
      root.openRightSidebar();
    } catch (error) { showError(error); }
  }, [root, scope, showError, base]);
  const openHtmlInSidebar = useCallback((html: string, title: string) => {
    const target_scope = scope ?? root.resource_workspace.current_scope_key;
    root.resource_workspace.openHtmlPreview(target_scope, html, title);
    root.openRightSidebar();
  }, [root, scope]);
  return <>
    <MarkdownContent theme={theme} allow_relative_local_resources={!!base} is_streaming={props.is_streaming} text={props.text} load_local_image={scope ? loadImage : undefined}
      on_local_resource_open={scope ? open : undefined}
      on_open_html_in_sidebar={openHtmlInSidebar}
      on_local_resource_context_menu={scope ? (reference, location) => { try { setMenu({path:hostFilePath(reference, base),location}); } catch (error) { showError(error); } } : undefined}/>
    {menu && scope && <ContextMenu location={menu.location} on_close={() => setMenu(null)} items={[
      {label:"在资源栏打开",on_select:()=>open(hostFileUri(menu.path))},
      {label:"下载文件",on_select:()=>{void root.files.downloadHostFile(menu.path).catch(showError);}},
      ...(root.files.native_host ? [
        {label:"使用系统应用打开",on_select:()=>{void registerLocalFileUri(hostFileUri(menu.path)).then((r)=>openLocalResourceInSystem(r.resource_key)).catch(showError);}},
        {label:revealFileLabel(),on_select:()=>{void registerLocalFileUri(hostFileUri(menu.path)).then((r)=>revealLocalResourceInDirectory(r.resource_key)).catch(showError);}},
      ] : []),
    ]}/>}
  </>;
});
