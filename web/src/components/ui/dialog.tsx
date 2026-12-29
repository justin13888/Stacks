import { X } from "lucide-react";
import { Dialog as DialogPrimitive, VisuallyHidden } from "radix-ui";
import {
  type ComponentProps,
  createContext,
  type ReactNode,
  useContext,
  useState,
} from "react";
import { cn } from "@/lib/cn";

// Radix Dialog: focus is trapped while open and returned on close to what
// opened it, Escape and an outside click dismiss, and the content is labelled
// by its title and described by its description.

/**
 * What to return focus to, best first: the element that opened the dialog,
 * then, if that sits in another dialog, whatever opened that one.
 */
type Openers = readonly HTMLElement[];

const OpenersContext = createContext<Openers>([]);

/** The openers of each dialog on the page, by its content element. */
const openersOf = new WeakMap<Element, Openers>();

/**
 * The element with focus or, when that is a menu item or a `Select` option,
 * the trigger of its popup.
 */
function currentOpeners(): Openers {
  let opener = document.activeElement;
  // The item goes away with its popup. Radix labels a menu by its trigger, and
  // points a select's trigger at the listbox while that is open.
  const popup = opener?.closest("[role=menu], [role=listbox]");
  if (popup?.matches("[role=menu]")) {
    opener = document.getElementById(
      popup.getAttribute("aria-labelledby") ?? "",
    );
  } else if (popup) {
    opener = document.querySelector(
      `[role=combobox][aria-controls="${popup.id}"]`,
    );
  }
  if (!(opener instanceof HTMLElement) || opener === document.body) return [];
  const dialog = opener.closest("[role=dialog]");
  return [opener, ...((dialog && openersOf.get(dialog)) ?? [])];
}

/**
 * Radix returns focus only to its own `DialogTrigger`. A dialog opened from
 * state has none, so this remembers what had focus when `open` turned true.
 */
export function Dialog(props: ComponentProps<typeof DialogPrimitive.Root>) {
  const open = props.open ?? false;
  const [wasOpen, setWasOpen] = useState(false);
  const [openers, setOpeners] = useState<Openers>([]);
  // Read while rendering: by the time an effect runs, a menu item is gone and
  // an `autoFocus` field in the dialog has taken focus.
  if (open !== wasOpen) {
    setWasOpen(open);
    if (open) setOpeners(currentOpeners());
  }
  return (
    <OpenersContext value={openers}>
      <DialogPrimitive.Root {...props} />
    </OpenersContext>
  );
}

export const DialogTrigger = DialogPrimitive.Trigger;
export const DialogClose = DialogPrimitive.Close;

export const overlayClass =
  "fixed inset-0 z-40 bg-overlay backdrop-blur-[2px] data-[state=open]:animate-fade-in";

export interface DialogContentProps {
  /** Names the dialog; required for assistive technology. */
  title: string;
  /** Hide the title visually (it still names the dialog). */
  hideTitle?: boolean;
  description?: string;
  hideDescription?: boolean;
  children: ReactNode;
  /** Omit the corner close button (e.g. the palette closes on Escape). */
  hideClose?: boolean;
  className?: string;
  onOpenAutoFocus?: (event: Event) => void;
}

export function DialogContent({
  title,
  hideTitle = false,
  description,
  hideDescription = false,
  children,
  hideClose = false,
  className,
  onOpenAutoFocus,
}: DialogContentProps) {
  const openers = useContext(OpenersContext);
  const titleNode = (
    <DialogPrimitive.Title className="text-lg font-semibold text-fg">
      {title}
    </DialogPrimitive.Title>
  );
  const descriptionNode = description ? (
    <DialogPrimitive.Description className="text-sm text-fg-muted">
      {description}
    </DialogPrimitive.Description>
  ) : null;

  return (
    <DialogPrimitive.Portal>
      <DialogPrimitive.Overlay className={overlayClass} />
      <DialogPrimitive.Content
        ref={(node) => {
          if (node) openersOf.set(node, openers);
        }}
        onOpenAutoFocus={onOpenAutoFocus}
        onCloseAutoFocus={(event) => {
          const opener = openers.find((element) => element.isConnected);
          if (!opener) return;
          event.preventDefault();
          // Focus is elsewhere only when something took it, like a next dialog.
          if (document.activeElement === document.body) opener.focus();
        }}
        // Without a description Radix warns unless told there is none.
        {...(description ? {} : { "aria-describedby": undefined })}
        className={cn(
          "fixed top-1/2 left-1/2 z-50 flex max-h-[85vh] w-[min(92vw,32rem)] -translate-x-1/2 -translate-y-1/2",
          "flex-col gap-4 overflow-hidden rounded-xl border border-line bg-surface p-6 text-fg shadow-overlay",
          "data-[state=open]:animate-fade-in focus:outline-none",
          className,
        )}
      >
        {(!hideTitle || (descriptionNode && !hideDescription)) && (
          <div className="flex flex-col gap-1 pr-8">
            {!hideTitle && titleNode}
            {!hideDescription && descriptionNode}
          </div>
        )}
        {hideTitle && <VisuallyHidden.Root>{titleNode}</VisuallyHidden.Root>}
        {hideDescription && descriptionNode && (
          <VisuallyHidden.Root>{descriptionNode}</VisuallyHidden.Root>
        )}
        {children}
        {!hideClose && (
          <DialogPrimitive.Close
            aria-label="Close"
            className={cn(
              "absolute top-4 right-4 inline-flex size-8 items-center justify-center rounded-sm",
              "text-fg-muted transition-colors hover:bg-surface-raised hover:text-fg",
            )}
          >
            <X aria-hidden className="size-4" />
          </DialogPrimitive.Close>
        )}
      </DialogPrimitive.Content>
    </DialogPrimitive.Portal>
  );
}
