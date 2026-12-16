// Moves the Dbot block inside a personal layout tree. herdr-app decides placement by the layout,
// not by mod.json (`place` only picks the first dock, at the layout root = full window height).
// A mod can read `layout()` and write a new tree with `run("layout.set", { layout })`.
export const PLACES = [
  { id: "right", label: "오른쪽" },
  { id: "left", label: "왼쪽" },
  { id: "bottom", label: "아래" },
  { id: "sidebar", label: "사이드바" },
];

const SIZE = { right: 340, left: 340, bottom: 260, sidebar: 260 };
const isDbot = (n) => n?.type === "block" && n.content?.mod === "dbot";
const isTab = (n) => n?.type === "block" && n.content?.tab;

function find(node, test, parent = null) {
  if (test(node)) return { node, parent };
  for (const child of node.children ?? []) {
    const hit = find(child, test, node);
    if (hit) return hit;
  }
  return null;
}

// Where the block sits now: "sidebar" (root column without the tab area), "right"/"left"/"bottom"
// (relative to the tab area), "root" (the first-dock spot: full height, over the top bar), or null.
export function where(tree) {
  const me = find(tree, isDbot);
  const main = find(tree, isTab);
  if (!me || !main) return null;
  if (me.parent === tree) return "root";
  const root = tree.children?.find((c) => find(c, isDbot));
  if (root && !find(root, isTab)) return "sidebar";
  if (me.parent === main.parent && me.parent.type === "row") return me.parent.children.indexOf(me.node) < me.parent.children.indexOf(main.node) ? "left" : "right";
  return "bottom";
}

// Returns a new tree with the Dbot block moved to `place`; throws when the layout has no such slot.
export function move(layout, place) {
  const tree = JSON.parse(JSON.stringify(layout));
  const me = find(tree, isDbot);
  if (!me) throw new Error("이 레이아웃에는 Dbot 블록이 없어요");
  const block = me.node;
  me.parent?.children.splice(me.parent.children.indexOf(block), 1);
  const px = SIZE[place];
  if (!px) throw new Error(`알 수 없는 위치: ${place}`);
  block.size = { px };

  if (place === "sidebar") {
    const side = tree.children?.find((c) => c.type === "column" && !find(c, isTab));
    if (!side) throw new Error("이 레이아웃에는 사이드바가 없어요");
    side.children.splice(side.children.length >= 3 ? side.children.length - 1 : side.children.length, 0, block);
    return tree;
  }

  const main = find(tree, isTab);
  if (!main) throw new Error("이 레이아웃에는 터미널 영역이 없어요");
  // Slot = a container of the wanted axis next to the tab area, wrapping it when it has none.
  const wrap = (node, parent, type) => {
    const box = { id: "dbot-slot", type, children: [node] };
    if (!parent) throw new Error("이 레이아웃은 터미널 영역을 감쌀 수 없어요");
    parent.children[parent.children.indexOf(node)] = box;
    return box;
  };
  if (place === "bottom") {
    let at = main.node, parent = main.parent;
    if (parent?.type !== "column") {
      const up = find(tree, (n) => n === parent);
      at = parent;
      parent = up.parent?.type === "column" ? up.parent : wrap(at, up.parent, "column");
    }
    parent.children.splice(parent.children.indexOf(at) + 1, 0, block);
  } else {
    const parent = main.parent?.type === "row" ? main.parent : wrap(main.node, main.parent, "row");
    if (place === "right") parent.children.push(block);
    else parent.children.splice(0, 0, block);
  }
  return tree;
}
