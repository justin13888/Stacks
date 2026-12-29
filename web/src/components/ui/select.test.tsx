import { render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { useState } from "react";
import { describe, expect, test, vi } from "vitest";
import { ConfirmDialog } from "./confirm-dialog";
import { Select } from "./select";

const OPTIONS = [
  { value: "planning", label: "Planning" },
  { value: "watching", label: "Watching" },
  { value: "completed", label: "Completed" },
] as const;

type Value = (typeof OPTIONS)[number]["value"];

function Harness({ onChange }: { onChange: (value: Value) => void }) {
  const [value, setValue] = useState<Value | undefined>(undefined);
  return (
    <Select
      label="Status"
      value={value}
      options={OPTIONS}
      onValueChange={(next) => {
        setValue(next);
        onChange(next);
      }}
    />
  );
}

/** A choice that asks before it takes effect, as the admin role picker does. */
function ConfirmHarness({ onConfirm }: { onConfirm: () => void }) {
  const [asking, setAsking] = useState(false);
  return (
    <>
      <Select
        label="Status"
        value="planning"
        options={OPTIONS}
        onValueChange={() => setAsking(true)}
      />
      <ConfirmDialog
        open={asking}
        onOpenChange={setAsking}
        title="Change the status?"
        description="It takes effect at once."
        confirmLabel="Change it"
        onConfirm={onConfirm}
      />
    </>
  );
}

describe("Select", () => {
  test("is a labelled combobox that opens a listbox and picks an option", async () => {
    const onChange = vi.fn();
    render(<Harness onChange={onChange} />);
    const trigger = screen.getByRole("combobox", { name: "Status" });
    expect(trigger).toHaveTextContent("Choose…");

    await userEvent.click(trigger);
    const listbox = await screen.findByRole("listbox");
    expect(listbox).toBeVisible();
    expect(screen.getAllByRole("option")).toHaveLength(3);

    await userEvent.click(screen.getByRole("option", { name: "Watching" }));
    expect(onChange).toHaveBeenCalledWith("watching");
    expect(trigger).toHaveTextContent("Watching");
  });

  test("works from the keyboard", async () => {
    const onChange = vi.fn();
    render(<Harness onChange={onChange} />);
    screen.getByRole("combobox", { name: "Status" }).focus();
    await userEvent.keyboard("{Enter}");
    await screen.findByRole("listbox");
    await userEvent.keyboard("{ArrowDown}{Enter}");
    expect(onChange).toHaveBeenCalledOnce();
  });

  test("returns focus to the trigger after a choice", async () => {
    render(<Harness onChange={vi.fn()} />);
    const trigger = screen.getByRole("combobox", { name: "Status" });
    trigger.focus();
    await userEvent.keyboard("{Enter}");
    await screen.findByRole("listbox");
    await userEvent.keyboard("{ArrowDown}{Enter}");
    await waitFor(() => expect(trigger).toHaveFocus());
    expect(screen.queryByRole("listbox")).not.toBeInTheDocument();
  });

  test.each([
    ["Enter", "{Enter}"],
    ["Space", " "],
  ])(
    "choosing with %s keeps the dialog it opens, and its focus",
    async (_, key) => {
      const onConfirm = vi.fn();
      render(<ConfirmHarness onConfirm={onConfirm} />);
      screen.getByRole("combobox", { name: "Status" }).focus();
      await userEvent.keyboard("{Enter}");
      await screen.findByRole("listbox");
      await userEvent.keyboard(`{ArrowDown}${key}`);
      // Radix hands focus back in a timer after the listbox goes away.
      await new Promise((resolve) => setTimeout(resolve, 0));

      expect(screen.queryByRole("listbox")).not.toBeInTheDocument();
      expect(
        screen.getByRole("dialog", { name: "Change the status?" }),
      ).toBeVisible();
      expect(screen.getByRole("button", { name: "Cancel" })).toHaveFocus();
      expect(onConfirm).not.toHaveBeenCalled();
    },
  );
});
