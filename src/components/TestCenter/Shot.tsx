import { useEffect, useState } from "react";

import { getTestShot } from "../../ipc/testing";

/** 一張截圖；按一下看原尺寸。 */
export function Shot({ id, name }: { id: string; name: string }) {
  const [src, setSrc] = useState<string | null>(null);
  const [full, setFull] = useState(false);
  useEffect(() => {
    let alive = true;
    getTestShot(id).then((s) => alive && setSrc(s)).catch(() => {});
    return () => {
      alive = false;
    };
  }, [id]);
  if (!src) return <span className="ac-order-hint">{name}</span>;
  return (
    <>
      <img src={src} alt={name} onClick={() => setFull(true)} />
      {full && <button type="button" className="tc-full" aria-label={name} onClick={() => setFull(false)}><img src={src} alt={name} /></button>}
    </>
  );
}
