import { render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { useState } from "react";
import { describe, expect, test } from "vitest";
import { Button } from "./button";
import { Dialog, DialogClose, DialogContent, DialogTrigger } from "./dialog";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuTrigger,
} from "./dropdown-menu";
import { Select } from "./select";

function Harness() {
  return (
    <Dialog>
      <DialogTrigger asChild>
        <Button>Delete list</Button>
      </DialogTrigger>
      <DialogContent
        title="Delete this list?"
        description="Its titles stay in your library."
      >
        <DialogClose asChild>
          <Button variant="danger">Delete</Button>
        </DialogClose>
      </DialogContent>
    </Dialog>
  );
}

describe("Dialog", () => {
  test("is a modal dialog named by its title and described by its description", async () => {
    render(<Harness />);
    await userEvent.click(screen.getByRole("button", { name: "Delete list" }));
    const dialog = screen.getByRole("dialog", { name: "Delete this list?" });
    expect(dialog).toHaveAccessibleDescription(
      "Its titles stay in your library.",
    );
    // Focus moves into the dialog.
    expect(dialog).toContainElement(document.activeElement as HTMLElement);
  });

  test("Escape closes it and returns focus to the trigger", async () => {
    render(<Harness />);
    const trigger = screen.getByRole("button", { name: "Delete list" });
    await userEvent.click(trigger);
    expect(screen.getByRole("dialog")).toBeInTheDocument();
    await userEvent.keyboard("{Escape}");
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
    expect(trigger).toHaveFocus();
  });

  test("Tab stays inside the dialog", async () => {
    render(<Harness />);
    await userEvent.click(screen.getByRole("button", { name: "Delete list" }));
    const dialog = screen.getByRole("dialog");
    for (let i = 0; i < 4; i++) {
      await userEvent.tab();
      expect(dialog).toContainElement(document.activeElement as HTMLElement);
    }
  });

  test("the corner button closes it", async () => {
    render(<Harness />);
    await userEvent.click(screen.getByRole("button", { name: "Delete list" }));
    await userEvent.click(screen.getByRole("button", { name: "Close" }));
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
  });
});

/** Dialogs opened from state, as the app does, with no `DialogTrigger`. */
function StateHarness() {
  const [open, setOpen] = useState<"first" | "second" | null>(null);
  const [removed, setRemoved] = useState(false);
  const close = (next: boolean) => {
    if (!next) setOpen(null);
  };
  return (
    <>
      {!removed && <Button onClick={() => setOpen("first")}>Edit</Button>}
      <DropdownMenu>
        <DropdownMenuTrigger asChild>
          <Button>More</Button>
        </DropdownMenuTrigger>
        <DropdownMenuContent>
          <DropdownMenuItem onSelect={() => setOpen("first")}>
            Edit…
          </DropdownMenuItem>
        </DropdownMenuContent>
      </DropdownMenu>
      <Select
        label="Role"
        value="user"
        options={[
          { value: "user", label: "User" },
          { value: "admin", label: "Admin" },
        ]}
        onValueChange={() => setOpen("first")}
      />
      <Dialog open={open === "first"} onOpenChange={close}>
        <DialogContent title="First">
          <Button onClick={() => setOpen("second")}>Next</Button>
          <Button
            onClick={() => {
              setRemoved(true);
              setOpen(null);
            }}
          >
            Remove
          </Button>
        </DialogContent>
      </Dialog>
      <Dialog open={open === "second"} onOpenChange={close}>
        <DialogContent title="Second">
          <input aria-label="Name" autoFocus />
        </DialogContent>
      </Dialog>
    </>
  );
}

describe("A Dialog opened from state", () => {
  const button = (name: string) => screen.getByRole("button", { name });
  const closed = () =>
    waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());

  test("returns focus to the button that opened it, each time", async () => {
    render(<StateHarness />);
    for (let i = 0; i < 2; i++) {
      await userEvent.click(button("Edit"));
      await userEvent.keyboard("{Escape}");
      await closed();
      await waitFor(() => expect(button("Edit")).toHaveFocus());
    }
  });

  test.each(["keyboard", "pointer"])(
    "returns focus to the menu's trigger when a menu item opened it by %s",
    async (how) => {
      render(<StateHarness />);
      if (how === "keyboard") {
        button("More").focus();
        await userEvent.keyboard("{Enter}");
        await screen.findByRole("menuitem", { name: "Edit…" });
        await userEvent.keyboard("{Enter}");
      } else {
        await userEvent.click(button("More"));
        await userEvent.click(screen.getByRole("menuitem", { name: "Edit…" }));
      }
      const dialog = await screen.findByRole("dialog", { name: "First" });
      await waitFor(() =>
        expect(dialog).toContainElement(document.activeElement as HTMLElement),
      );
      await userEvent.keyboard("{Escape}");
      await closed();
      await waitFor(() => expect(button("More")).toHaveFocus());
    },
  );

  test.each(["pointer", "keyboard"])(
    "returns focus to the select when choosing an option opened it by %s",
    async (how) => {
      render(<StateHarness />);
      const select = screen.getByRole("combobox", { name: "Role" });
      if (how === "pointer") {
        await userEvent.click(select);
        await userEvent.click(screen.getByRole("option", { name: "Admin" }));
      } else {
        select.focus();
        await userEvent.keyboard("{Enter}");
        await screen.findByRole("option", { name: "Admin" });
        await userEvent.keyboard("{ArrowDown}");
        await waitFor(() =>
          expect(screen.getByRole("option", { name: "Admin" })).toHaveFocus(),
        );
        await userEvent.keyboard("[Space]");
      }
      const dialog = await screen.findByRole("dialog", { name: "First" });
      await waitFor(() =>
        expect(dialog).toContainElement(document.activeElement as HTMLElement),
      );
      await userEvent.keyboard("{Escape}");
      await closed();
      await waitFor(() => expect(select).toHaveFocus());
    },
  );

  test("opened from a dialog it replaces, keeps focus and then returns it to what opened that one", async () => {
    render(<StateHarness />);
    await userEvent.click(button("Edit"));
    await userEvent.click(button("Next"));
    // Let the first dialog's own return of focus run.
    await new Promise((resolve) => setTimeout(resolve, 0));
    expect(screen.getByRole("textbox", { name: "Name" })).toHaveFocus();
    await userEvent.keyboard("{Escape}");
    await closed();
    await waitFor(() => expect(button("Edit")).toHaveFocus());
  });

  test("closes quietly when what opened it is gone", async () => {
    render(<StateHarness />);
    await userEvent.click(button("Edit"));
    await userEvent.click(button("Remove"));
    await closed();
    await new Promise((resolve) => setTimeout(resolve, 0));
    expect(document.body).toHaveFocus();
  });
});
