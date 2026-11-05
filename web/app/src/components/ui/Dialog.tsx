import { useEffect, useRef, type ReactNode } from 'react';
import { X } from '@phosphor-icons/react';
import { IconButton } from './IconButton';

/** A modal dialog (native <dialog>: focus trap, Esc to close, backdrop). */
export function Dialog({ open, onClose, title, children, footer, wide }: { open: boolean; onClose: () => void; title: ReactNode; children: ReactNode; footer?: ReactNode; wide?: boolean }) {
  const ref = useRef<HTMLDialogElement>(null);
  useEffect(() => {
    const d = ref.current;
    if (!d) return;
    if (open && !d.open) d.showModal?.();
    if (!open && d.open) d.close?.();
  }, [open]);
  return (
    <dialog
      ref={ref}
      onClose={onClose}
      onCancel={(e) => {
        e.preventDefault();
        onClose();
      }}
      className={`m-auto w-[calc(100%-32px)] ${wide ? 'max-w-3xl' : 'max-w-lg'} rounded-2xl border border-hairline bg-surface p-0 text-ink backdrop:bg-black/40`}
    >
      <div className="flex items-center gap-2 border-b border-hairline px-5 py-3">
        <h2 className="flex-1 text-[15px] font-medium">{title}</h2>
        <IconButton label="Close" icon={<X size={16} />} size="sm" onClick={onClose} />
      </div>
      <div className="max-h-[70vh] overflow-auto px-5 py-4">{children}</div>
      {footer && <div className="flex justify-end gap-2 border-t border-hairline px-5 py-3">{footer}</div>}
    </dialog>
  );
}
