// The QR Settings › Machines & devices shows for a device invite (C46): dark modules on white, with a quiet
// zone, drawn as SVG from `uqr` (the Mac uses Core Image, `QRCodeImage.swift`).
import { useMemo } from 'react';
import { encode } from 'uqr';
import './settings.css';

export function InviteQrCode({ payload, size = 240 }: { payload: string; size?: number }) {
  const path = useMemo(() => {
    const { data } = encode(payload, { ecc: 'M', border: 2 });
    let d = '';
    data.forEach((row, y) => {
      row.forEach((dark, x) => {
        if (dark) d += `M${String(x)} ${String(y)}h1v1h-1z`;
      });
    });
    return { d, modules: data.length };
  }, [payload]);
  return (
    <svg
      className="machines-qr"
      role="img"
      aria-label="Invite QR code"
      width={size}
      height={size}
      viewBox={`0 0 ${String(path.modules)} ${String(path.modules)}`}
      shapeRendering="crispEdges"
    >
      <rect width={path.modules} height={path.modules} fill="#fff" />
      <path d={path.d} fill="#000" />
    </svg>
  );
}
