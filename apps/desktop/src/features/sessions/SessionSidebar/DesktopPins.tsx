import { DESKTOP_PINS } from "../../../stores/SidebarOrderStore";
import { desktopPinKey } from "../../../stores/DesktopPinsStore";
import { observer } from "mobx-react-lite";
import { useRootStore } from "../../../stores/RootStoreContext";
import { SessionSidebarRow } from "./SessionSidebarRow";
import styles from "./index.module.scss";

export const DesktopPins = observer(function DesktopPins() {
  const store = useRootStore();
  const scope_attr = JSON.stringify(DESKTOP_PINS);
  const aria_busy = store.sidebar_order.isPending(DESKTOP_PINS);

  return (
    <div className={styles.session_list} data-indent="root">
      {store.pins.error && (
        <div role="alert">
          {store.pins.error}
          {!store.pins.value.imported && (
            <button type="button" disabled={store.pins.busy} onClick={() => void store.retryPinImport()}>
              重试导入
            </button>
          )}
        </div>
      )}
      {store.sidebar_order.rows(DESKTOP_PINS, store.pins.value.items, desktopPinKey).map((pin) => {
        const projection = pin.device ? store.network.contexts.get(pin.device)?.projection : store.local_projection;
        const execution = pin.device ? store.network.contexts.get(pin.device)?.live_execution : store.local_live_execution;
        const current = projection?.sessionSummary(pin.session_id);
        const title = current?.title ?? pin.title;
        const device = pin.device ? store.network.devices.find((item) => item.id === pin.device) : null;
        const name = device?.name ?? pin.device_name;
        const hint = pin.device && !device?.online ? " · 离线或暂不可访问" : "";
        return (
          <SessionSidebarRow
            aria_busy={aria_busy}
            can_pin
            device={pin.device}
            is_pinned
            item_attr={desktopPinKey(pin)}
            key={JSON.stringify([pin.device, pin.session_id])}
            on_select={() => void store.selectSession(pin.session_id, pin.device)}
            on_toggle_pin={() => void store.removePin(pin)}
            pin_disabled={store.pins.busy}
            prefix_icon={pin.device ? "desktop" : undefined}
            running={Boolean(execution?.activeRunId(pin.session_id, current?.active_run_id))}
            scope_attr={scope_attr}
            selected={store.navigation.target_device === pin.device && store.navigation.selected_session_id === pin.session_id}
            session={current}
            session_id={pin.session_id}
            title={title}
            tooltip={`${title} · ${name}${hint}`}
            variant="pinned"
          />
        );
      })}
    </div>
  );
});
