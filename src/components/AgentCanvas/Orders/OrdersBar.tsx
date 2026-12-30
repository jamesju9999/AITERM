import { useState } from "react";

import { useLocale } from "../../../contexts/LocaleContext";
import type { OrderSettings, OrderSummary } from "../../../ipc/orders";
import { NewOrderDialog } from "./NewOrderDialog";
import { OrderDetailDialog } from "./OrderDetailDialog";
import { OrderSettingsDialog } from "./OrderSettingsDialog";
import { endedOrders, isEnded, openOrders, orderTone, type OrderFilter } from "./orderView";
import "./index.css";

/** 工單列：每張工單的階段一眼看完，等人審核的排最前面；點開看內容與審核。 */
export function OrdersBar({
  projectId,
  settings,
  orders,
  filter,
  onFilter,
  onChanged,
  onOpenVerify,
  isActive,
}: {
  projectId: string;
  settings: OrderSettings;
  orders: OrderSummary[];
  filter: OrderFilter;
  onFilter: (f: OrderFilter) => void;
  onChanged: () => Promise<void>;
  /** 打開驗收報告。 */
  onOpenVerify: (cardId: string) => void;
  /** 這個分頁正在畫面上；分頁切走後仍掛著，但不能再收拖進視窗的檔案。 */
  isActive: boolean;
}) {
  const { t } = useLocale();
  const [openId, setOpenId] = useState<string | null>(null);
  const [creating, setCreating] = useState(false);
  const [configuring, setConfiguring] = useState(false);
  const [showEnded, setShowEnded] = useState(false);
  const ended = endedOrders(orders);
  const shown = [...openOrders(orders), ...(showEnded ? ended : [])];

  return (
    <div className="ac-orders" data-testid="ac-orders">
      <span className="ac-orders-label">{t.ord_title}</span>
      <div className="ac-orders-list">
        {shown.map((o) => (
          <button key={o.id} type="button" className={`ac-order ac-order--${orderTone(o)}`} data-testid={`order-${o.id}`} title={o.problems[0] ?? o.title} onClick={() => setOpenId(o.id)}>
            <span className="ac-order-title">{o.title}</span>
            <span className="ac-order-stage">
              {o.problems.length > 0 && !isEnded(o) ? t.ord_needs_help : t.ord_stage(o.stage)}
              {o.stage === "building" && o.total > 0 && ` ${o.passed}/${o.total}`}
            </span>
          </button>
        ))}
        {shown.length === 0 && <span className="ac-orders-empty">{!settings.enabled ? t.ord_disabled : ended.length > 0 ? t.rv_going_empty : t.ord_empty}</span>}
      </div>
      {ended.length > 0 && (
        <button type="button" className="aiterm-btn aiterm-btn--ghost aiterm-btn--sm" aria-expanded={showEnded} onClick={() => setShowEnded((v) => !v)}>
          {t.ord_ended(ended.length)}
        </button>
      )}
      {orders.length > 0 && (
        <label className="ac-ctl">
          {t.ord_filter}
          <select value={filter} data-testid="order-filter" onChange={(e) => onFilter(e.target.value)}>
            <option value="all">{t.ord_filter_all}</option>
            <option value="plain">{t.ord_filter_plain}</option>
            {orders.map((o) => (
              <option key={o.id} value={o.id}>
                {o.title}
              </option>
            ))}
          </select>
        </label>
      )}
      <button type="button" className="aiterm-btn aiterm-btn--ghost aiterm-btn--sm" data-testid="order-settings" onClick={() => setConfiguring(true)}>
        {t.ord_settings}
      </button>
      {settings.enabled && (
        <button type="button" className="aiterm-btn aiterm-btn--secondary aiterm-btn--sm" data-testid="order-new" onClick={() => setCreating(true)}>
          {t.ord_new}
        </button>
      )}

      {creating && <NewOrderDialog projectId={projectId} acceptsDrop={isActive} onClose={() => setCreating(false)} onCreated={onChanged} />}
      {configuring && <OrderSettingsDialog projectId={projectId} settings={settings} onClose={() => setConfiguring(false)} onSaved={onChanged} />}
      {openId && <OrderDetailDialog key={openId} orderId={openId} summary={orders.find((o) => o.id === openId)} onClose={() => setOpenId(null)} onChanged={onChanged} onOpenVerify={onOpenVerify} />}
    </div>
  );
}
