import { ListPlus, MoreHorizontal, Tag as TagIcon, Trash2 } from "lucide-react";
import { useState } from "react";
import type { LibraryEntry, TitleDetail } from "@/api/schemas";
import { Button } from "@/components/ui/button";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuSeparator,
  DropdownMenuTrigger,
} from "@/components/ui/dropdown-menu";
import { useRemoveEntry } from "@/features/library/entry";
import { AddToListDialog } from "@/features/lists/add-to-list";
import { ManageTagsDialog } from "@/features/tags/manage-tags";
import { TagAssignDialog } from "@/features/tags/tag-assign";

/**
 * The title page's "More" menu: add the title to a list, and (once it is in
 * the library, which tags belong to) change its tags, or remove it from the
 * library (to the trash, with an undo).
 */
export function TitleActions({
  title,
  name,
  entry,
}: {
  title: TitleDetail;
  /** The title in the user's title language. */
  name: string;
  /** The caller's entry for the title; `null` when it is not in the library. */
  entry: LibraryEntry | null;
}) {
  const [open, setOpen] = useState<"list" | "tags" | "manage" | null>(null);
  const remove = useRemoveEntry();
  const onOpenChange = (which: typeof open) => (next: boolean) =>
    setOpen(next ? which : null);
  return (
    <>
      <DropdownMenu>
        <DropdownMenuTrigger asChild>
          <Button
            variant="ghost"
            aria-label={`More for ${name}`}
            className="ml-auto"
          >
            <MoreHorizontal aria-hidden className="size-4" />
            More
          </Button>
        </DropdownMenuTrigger>
        <DropdownMenuContent align="end">
          <DropdownMenuItem onSelect={() => setOpen("list")}>
            <ListPlus aria-hidden className="size-4" />
            Add to list…
          </DropdownMenuItem>
          {entry && (
            <>
              <DropdownMenuItem onSelect={() => setOpen("tags")}>
                <TagIcon aria-hidden className="size-4" />
                Tags…
              </DropdownMenuItem>
              <DropdownMenuSeparator />
              <DropdownMenuItem
                disabled={remove.isPending}
                onSelect={() => remove.mutate({ ref: title.ref, name })}
              >
                <Trash2 aria-hidden className="size-4" />
                Remove from library
              </DropdownMenuItem>
            </>
          )}
        </DropdownMenuContent>
      </DropdownMenu>
      {entry && (
        <TagAssignDialog
          titles={[{ ref: title.ref, tags: entry.tags }]}
          subject={name}
          open={open === "tags"}
          onOpenChange={onOpenChange("tags")}
          onManage={() => setOpen("manage")}
        />
      )}
      <AddToListDialog
        title={title}
        open={open === "list"}
        onOpenChange={onOpenChange("list")}
      />
      <ManageTagsDialog
        open={open === "manage"}
        onOpenChange={onOpenChange("manage")}
      />
    </>
  );
}
