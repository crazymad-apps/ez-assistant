import { observer } from "mobx-react-lite";
import { getAppBrand } from "../../../brand";
import type { MokiCharacterVariant } from "../../../components/MokiBrand";
import type { ApplicationConnectionStore } from "../ApplicationConnectionStore";
import { LoginOptionsDialog } from "../LoginOptionsDialog";
import { RuntimeConnectionForm } from "../RuntimeConnectionForm";
import { RuntimeEntryLayout } from "../RuntimeEntryLayout";

type DesktopEntryPageProps = {
  readonly connection: ApplicationConnectionStore;
};

export const DesktopEntryPage = observer(function DesktopEntryPage({
  connection,
}: DesktopEntryPageProps) {
  const brand = getAppBrand();
  let heading = connection.mode === "enterprise" ? `登录 ${brand.title}` : `进入 ${brand.title}`;
  let subtitle = "与你的工作搭子，接着往前。";
  let mascot_pose: MokiCharacterVariant = "wave";

  if (connection.update_required) {
    heading = `升级 ${brand.title} 后继续`;
    subtitle = "当前客户端需要更新以兼容工作空间。";
    mascot_pose = "question";
  } else if (connection.organization_selection) {
    heading = "选择工作组织";
    subtitle = "身份已验证，选择本次进入的企业空间。";
    mascot_pose = "present";
  } else if (connection.target === "local" && connection.local_state === "upgrade_required") {
    heading = "更新本机 Runtime";
    subtitle = "升级完成后将自动备份并恢复工作空间。";
    mascot_pose = "question";
  } else if (
    connection.error
    || (connection.target === "local" && connection.local_state === "failed")
  ) {
    mascot_pose = "question";
  } else if (
    connection.pending
    || (connection.target === "local" && connection.local_state === "starting")
  ) {
    subtitle = "正在为你准备安静顺手的工作空间…";
    mascot_pose = "thinking";
  } else if (connection.target === "remote") {
    heading = connection.mode === "enterprise" ? `登录远程 ${brand.title}` : "连接其他 Runtime";
    subtitle = "输入远程 Host 地址与访问凭据，跨端继续协作。";
    mascot_pose = "listen";
  }

  const mode_label = connection.mode === "enterprise" ? "企业模式" : "个人模式";

  return (
    <RuntimeEntryLayout
      heading={heading}
      mascot_pose={mascot_pose}
      mode_label={mode_label}
      subtitle={subtitle}
    >
      <RuntimeConnectionForm connection={connection} />
      <LoginOptionsDialog connection={connection} />
    </RuntimeEntryLayout>
  );
});
