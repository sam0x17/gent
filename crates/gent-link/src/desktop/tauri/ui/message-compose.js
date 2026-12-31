// Keep paste, drop and the file chooser on the same draft and upload path.
// Adding files is always a preview. Only the normal Send action submits them.
window.gentMessageCompose = (box, input, picker, add, send) => {
  picker.onchange = () => add(Array.from(picker.files));
  input.onpaste = event => {
    const files = Array.from(event.clipboardData?.files || []);
    if (!files.length) return;
    event.preventDefault();
    add(files);
  };
  box.ondragover = event => {
    if (event.target.closest(".reply-form")) {
      box.classList.remove("file-drop");
      return;
    }
    if (!event.dataTransfer.types.includes("Files")) return;
    event.preventDefault();
    event.dataTransfer.dropEffect = "copy";
    box.classList.add("file-drop");
  };
  box.ondragleave = event => {
    if (!box.contains(event.relatedTarget)) box.classList.remove("file-drop");
  };
  box.ondrop = event => {
    box.classList.remove("file-drop");
    if (event.target.closest(".reply-form")) return;
    if (!event.dataTransfer.types.includes("Files")) return;
    event.preventDefault();
    add(Array.from(event.dataTransfer.files));
  };

  const marks = {b:"**", i:"*", u:"__", e:String.fromCharCode(96), "shift+x":"~~", "shift+s":"||"};
  const examples = {b:"bold", i:"italic", u:"underline", e:"code", "shift+x":"strikethrough", "shift+s":"spoiler"};
  input.onkeydown = event => {
    if (event.key === "Enter" && !event.shiftKey && !event.isComposing) {
      event.preventDefault();
      if (!send.disabled && !event.repeat) send.click();
      return;
    }
    if (!(event.ctrlKey || event.metaKey) || event.altKey || event.isComposing) return;
    const key = (event.shiftKey ? "shift+" : "") + event.key.toLowerCase();
    if (!Object.hasOwn(marks, key)) return;
    event.preventDefault();
    if (event.repeat) return;
    const start = input.selectionStart, end = input.selectionEnd;
    const content = input.value.slice(start, end) || examples[key];
    const block = key === "e" && content.includes("\n");
    const prefix = block ? marks.e.repeat(3) + "\n" : marks[key];
    const suffix = block ? "\n" + marks.e.repeat(3) : marks[key];
    const wrapped = start >= prefix.length && input.value.slice(start-prefix.length, start) === prefix &&
      input.value.slice(end, end+suffix.length) === suffix;
    if (wrapped) {
      input.setRangeText(content, start-prefix.length, end+suffix.length, "select");
    } else {
      if (input.value.length + prefix.length + suffix.length + content.length - end + start > input.maxLength) return;
      input.setRangeText(prefix + content + suffix, start, end);
      input.setSelectionRange(start + prefix.length, start + prefix.length + content.length);
    }
    input.dispatchEvent(new Event("input", {bubbles:true}));
  };
};
