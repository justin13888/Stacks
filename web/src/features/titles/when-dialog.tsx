import { type ReactNode, useState } from "react";
import type { RunDate } from "@/api/schemas";
import { Button, type ButtonVariant } from "@/components/ui/button";
import { Dialog, DialogClose, DialogContent } from "@/components/ui/dialog";
import {
  formatRunDate,
  todayWhen,
  toRunDate,
  type WhenBound,
  WhenField,
  type WhenValue,
  whenError,
} from "@/components/ui/when-field";

export interface WhenDialogProps {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  title: string;
  description: string;
  /** The field's legend, e.g. "Watched". */
  label: string;
  /** The confirming button's label, e.g. "Mark watched". */
  confirmLabel: string;
  pending?: boolean;
  /** The earliest date that makes sense here, e.g. when the run started. */
  notBefore?: WhenBound | null;
  onConfirm: (date: RunDate) => void;
}

/**
 * Asks when something happened, to the day, the month or the year, and
 * starts at today. The confirm button says the date it will record.
 */
export function WhenDialog({ open, onOpenChange, ...props }: WhenDialogProps) {
  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      {/* Mounted only while open, so each opening starts again at today. */}
      {open && <WhenForm {...props} />}
    </Dialog>
  );
}

function WhenForm({
  title,
  description,
  label,
  confirmLabel,
  pending = false,
  notBefore,
  onConfirm,
}: Omit<WhenDialogProps, "open" | "onOpenChange">) {
  const [value, setValue] = useState<WhenValue>(() => todayWhen());
  const error = whenError(value, undefined, notBefore);
  const date = toRunDate(value);
  return (
    <DialogContent title={title} description={description}>
      <form
        className="flex flex-col gap-5"
        onSubmit={(event) => {
          event.preventDefault();
          if (!error) onConfirm(date);
        }}
      >
        <WhenField
          label={label}
          value={value}
          onChange={setValue}
          error={error}
        />
        <div className="flex flex-wrap items-center justify-end gap-2">
          <DialogClose asChild>
            <Button variant="ghost">Cancel</Button>
          </DialogClose>
          <Button type="submit" loading={pending} disabled={error !== null}>
            {confirmLabel}
            {!error && (
              <span className="font-normal opacity-80">
                · {formatRunDate(date)}
              </span>
            )}
          </Button>
        </div>
      </form>
    </DialogContent>
  );
}

/**
 * A button that asks for a date and then acts on it. The button says so in
 * words: a date is never behind an icon alone.
 */
export function DatedAction({
  children,
  variant,
  dialog,
  onConfirm,
  pending,
}: {
  /** The button's visible label, e.g. "On another date…". */
  children: ReactNode;
  variant: ButtonVariant;
  dialog: Omit<
    WhenDialogProps,
    "open" | "onOpenChange" | "onConfirm" | "pending"
  >;
  /** Does the action on `date`; resolves once it is done. */
  onConfirm: (date: RunDate) => Promise<unknown>;
  pending: boolean;
}) {
  const [open, setOpen] = useState(false);
  return (
    <>
      <Button variant={variant} onClick={() => setOpen(true)}>
        {children}
      </Button>
      <WhenDialog
        {...dialog}
        open={open}
        onOpenChange={setOpen}
        pending={pending}
        onConfirm={(date) => {
          // A failure is reported where the action runs; the dialog stays.
          void onConfirm(date).then(
            () => setOpen(false),
            () => undefined,
          );
        }}
      />
    </>
  );
}
