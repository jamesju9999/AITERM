import { useLocale } from "../../contexts/LocaleContext";
import { useHelp } from "./useHelp";

type Items = (readonly [string, string] | false | undefined)[];

const List = ({ items }: { items: Items }) => <div>{items.filter((x) => !!x).map(([name, what]) => <p key={name}><b>{name}</b>{what}</p>)}</div>;

/** 頁首右邊的「?」，和 `HelpPanel` 一起用。 */
export function HelpButton() {
  const { t } = useLocale();
  const [on, toggle] = useHelp();
  return <button type="button" className="aiterm-btn aiterm-btn--ghost aiterm-btn--sm" aria-label={t.tc_page_help} title={t.tc_page_help} aria-expanded={on} onClick={toggle}>?</button>;
}

export function HelpPanel({ items }: { items: Items }) {
  const [on] = useHelp();
  return on && items.some(Boolean) ? <div className="tc-help"><List items={items} /></div> : null;
}

/** 視窗裡用的：就地展開，列出按鈕各是做什麼的。 */
export function Help({ items }: { items: Items }) {
  const { t } = useLocale();
  const [on, toggle] = useHelp();
  if (!items.some(Boolean)) return null;
  return (
    <details className="tc-help" open={on}>
      <summary onClick={(e) => { e.preventDefault(); toggle(); }}>{t.tc_help}</summary>
      <List items={items} />
    </details>
  );
}
