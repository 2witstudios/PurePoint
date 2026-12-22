// A composer attachment's chip: an image thumbnail or a file icon, the name and Remove. Used by
// the agent chat composer and the Point Guard composer.
import { attachmentThumbnailSrc, type ComposerAttachment } from '../../model/composerAttachment.ts';
import { Icon } from '../../theme/Icon.tsx';
import './attachmentChip.css';

export function AttachmentChip({
  file,
  onRemove,
  disabled = false,
}: {
  file: ComposerAttachment;
  onRemove: () => void;
  disabled?: boolean;
}) {
  // A data: URL, not blob: — the CSP's img-src does not allow blob: (and need not be widened).
  const url = attachmentThumbnailSrc(file);
  return (
    <div className="attachment-chip" data-testid="attachment-chip">
      {url !== null ? (
        <img src={url} alt="" className="attachment-chip-thumb" />
      ) : (
        <Icon name="doc.text" size={16} />
      )}
      <span className="attachment-chip-name">{file.name}</span>
      <button
        type="button"
        className="attachment-chip-remove"
        aria-label={`Remove ${file.name}`}
        disabled={disabled}
        onClick={onRemove}
      >
        <Icon name="xmark" size={10} />
      </button>
    </div>
  );
}
