// Port of apps/purepoint-macos/purepoint-macos/Views/Settings/AddDeviceSheet.swift (LANP-12,
// LANP-15): Add device, from Settings › Devices and the sidebar footer. Pair a phone or tablet
// with a one-time QR or code, or add a computer over SSH with the Add Machine form as it is.
//
// Differences from Swift:
// - The QR is drawn as SVG from `uqr` (the Mac uses Core Image).
// - A stopped Point Guard is not started here: Windows never starts it on its own after a failed
//   start (REQ-WINAPP-086), so the sheet offers Start / Retry instead.
import { useEffect, useMemo, useState } from 'react';
import { useStore } from 'zustand';
import { encode } from 'uqr';
import { field, text, type PointGuardServiceState } from '../../state/pointGuardService.ts';
import { pairingText, routeSummary } from '../../state/deviceCatalog.ts';
import { Icon } from '../../theme/Icon.tsx';
import { ChatSheet } from '../chat/pointGuardParts.tsx';
import { AddMachineForm, type AddMachineSheetProps } from '../sidebar/AddMachineSheet.tsx';
import '../chat/pointGuard.css';
import '../sidebar/sidebar.css';
import './settings.css';

export type AddDeviceMethod = 'code' | 'ssh';

const METHOD_TITLES: Record<AddDeviceMethod, string> = {
  code: 'Phone or tablet',
  ssh: 'Computer over SSH',
};

export function AddDeviceSheet({
  service,
  onDismiss,
  method: initialMethod = 'code',
  machineForm,
}: {
  service: PointGuardServiceState;
  onDismiss: () => void;
  method?: AddDeviceMethod;
  /** The Add Machine form's seams (tests). */
  machineForm?: Pick<AddMachineSheetProps, 'loadAliases' | 'testConnection'>;
}) {
  const [method, setMethod] = useState<AddDeviceMethod>(initialMethod);
  return (
    <ChatSheet title="Add device" onDone={onDismiss} width={460} testId="add-device-sheet">
      <div className="devices-add">
        <div className="settings-segmented" role="radiogroup" aria-label="Add">
          {(['code', 'ssh'] as const).map((item) => (
            <button
              key={item}
              type="button"
              role="radio"
              aria-checked={method === item}
              onClick={() => {
                setMethod(item);
              }}
            >
              {METHOD_TITLES[item]}
            </button>
          ))}
        </div>
        {method === 'code' ? (
          <DevicePairingCodeView service={service} />
        ) : (
          <AddMachineForm onDismiss={onDismiss} {...machineForm} />
        )}
      </div>
    </ChatSheet>
  );
}

/** A pairing code as a QR: dark modules on white, with a quiet zone. */
export function PairingQrCode({ payload, size = 240 }: { payload: string; size?: number }) {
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
      className="devices-qr"
      role="img"
      aria-label="Pairing QR code"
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

/**
 * A one-time pairing code for a phone or tablet: QR to scan, or text to copy and paste or type.
 * Each code adds one device and carries every route this PC listens on.
 */
export function DevicePairingCodeView({ service }: { service: PointGuardServiceState }) {
  const pg = useStore(service.store);
  const payload = text(field(pg.enrollment, 'payload'));
  const expiresAt = field(pg.enrollment, 'expiresAt');
  const enrollmentId = text(field(pg.enrollment, 'enrollmentId'));
  const [now, setNow] = useState(() => Date.now());
  // Copied applies to the code it copied; a new code shows Copy code again.
  const [copiedId, setCopiedId] = useState<string | null>(null);
  const copied = copiedId !== null && copiedId === enrollmentId;

  useEffect(() => {
    const timer = setInterval(() => {
      setNow(Date.now());
    }, 1000);
    return () => {
      clearInterval(timer);
    };
  }, []);

  // A code is created once Point Guard is ready; closing the sheet revokes an unused one.
  useEffect(() => {
    if (!pg.ready) return;
    void service.createPairingCode();
    return () => {
      void (async () => {
        await service.closeEnrollment();
        await service.refresh();
      })();
    };
  }, [service, pg.ready]);

  useEffect(() => {
    const run = { cancelled: false };
    // Stops once the code is used or expires (or the sheet closes).
    void service.pollEnrollment(() => run.cancelled);
    return () => {
      run.cancelled = true;
    };
  }, [service, enrollmentId]);

  const expired = typeof expiresAt !== 'number' || now >= expiresAt;
  const routes = routeSummary(pg.endpoints);

  return (
    <div className="pg-phone devices-pairing" data-testid="device-pairing-code">
      <p>
        On your iPhone or iPad, open PurePoint, go to Devices and choose Add computer. Scan this
        code, or paste or type it. Both devices must be on the same Wi-Fi or Tailscale network.
      </p>
      {pg.enrollmentStatus === 'consumed' ? (
        <span className="pg-setup-ok" role="status">
          <Icon name="checkmark.circle.fill" size={14} /> Device added
        </span>
      ) : payload !== null ? (
        expired ? (
          <p>This code has expired. Choose New code.</p>
        ) : (
          <>
            <PairingQrCode payload={payload} />
            <span className="pg-setup-caption">
              One-time code · expires {new Date(expiresAt).toLocaleTimeString()}
            </span>
            <button
              type="button"
              className="pg-button"
              title="Copy the code to paste or type on your phone or tablet"
              onClick={() => {
                void navigator.clipboard.writeText(pairingText(payload)).then(() => {
                  setCopiedId(enrollmentId);
                });
              }}
            >
              {copied ? 'Copied' : 'Copy code'}
            </button>
            {/* The same code as text, to read or type when the phone can't scan. */}
            <textarea
              className="devices-pairing-text"
              aria-label="Pairing code text"
              readOnly
              rows={3}
              value={pairingText(payload)}
              onFocus={(event) => {
                event.currentTarget.select();
              }}
            />
          </>
        )
      ) : pg.ready ? (
        <p>{pg.error ?? 'Preparing a one-time pairing code…'}</p>
      ) : pg.running ? (
        <p>{pg.error ?? 'Starting Point Guard…'}</p>
      ) : (
        <>
          <p>{pg.error ?? 'Start Point Guard to add phones and tablets.'}</p>
          <button type="button" className="pg-button" onClick={() => void service.start()}>
            Start / Retry
          </button>
        </>
      )}
      {routes !== null && <p className="pg-setup-caption">Reachable over {routes}</p>}
      <p className="pg-setup-caption">
        Each code adds one device. Change access or remove devices in Settings › Devices.
      </p>
      <div className="pg-setup-row devices-pairing-buttons">
        {pg.hasPendingEnrollmentCleanup && (
          <button
            type="button"
            className="pg-button"
            onClick={() => void service.retryEnrollmentCleanup()}
          >
            Retry revocation
          </button>
        )}
        <button
          type="button"
          className="pg-button"
          disabled={!pg.ready}
          onClick={() => {
            void (async () => {
              await service.closeEnrollment();
              await service.createPairingCode();
            })();
          }}
        >
          New code
        </button>
      </div>
    </div>
  );
}
