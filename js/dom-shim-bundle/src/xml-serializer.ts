// Standard `XMLSerializer` Web API implementation installed via `BootstrapContext`.

import { defineGlobals, type BootstrapContext } from "./globals.ts";

const NODE_ELEMENT = 1;
const NODE_TEXT = 3;
const NODE_CDATA_SECTION = 4;
const NODE_PROCESSING_INSTRUCTION = 7;
const NODE_COMMENT = 8;
const NODE_DOCUMENT = 9;
const NODE_DOCUMENT_TYPE = 10;
const NODE_DOCUMENT_FRAGMENT = 11;

interface SerializableAttr {
  name: string;
  value: string;
}

interface SerializableNode {
  nodeType: number;
  nodeName?: string;
  localName?: string;
  tagName?: string;
  name?: string;
  publicId?: string;
  systemId?: string;
  data?: string;
  nodeValue?: string | null;
  target?: string;
  outerHTML?: string;
  attributes?: ArrayLike<SerializableAttr>;
  childNodes?: ArrayLike<SerializableNode>;
}

function escapeText(text: string): string {
  return text.replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;");
}

function escapeAttr(value: string): string {
  return escapeText(value).replace(/"/g, "&quot;");
}

function serializeDocumentType(node: SerializableNode): string {
  const name = String(node.name ?? "");
  const publicId = String(node.publicId ?? "");
  const systemId = String(node.systemId ?? "");
  if (publicId && systemId) {
    return `<!DOCTYPE ${name} PUBLIC "${publicId}" "${systemId}">`;
  }
  if (publicId) {
    return `<!DOCTYPE ${name} PUBLIC "${publicId}">`;
  }
  if (systemId) {
    return `<!DOCTYPE ${name} SYSTEM "${systemId}">`;
  }
  return `<!DOCTYPE ${name}>`;
}

function serializeChildren(node: SerializableNode): string {
  const children = node.childNodes;
  if (!children) return "";
  let out = "";
  for (let i = 0; i < children.length; i++) {
    const child = children[i];
    if (child) {
      out += serializeNode(child);
    }
  }
  return out;
}

function serializeElement(node: SerializableNode): string {
  if (typeof node.outerHTML === "string") {
    return node.outerHTML;
  }
  const tag = String(node.localName ?? node.tagName ?? node.nodeName ?? "").toLowerCase();
  let attrs = "";
  const list = node.attributes;
  if (list) {
    for (let i = 0; i < list.length; i++) {
      const attr = list[i];
      if (attr) {
        attrs += ` ${attr.name}="${escapeAttr(String(attr.value ?? ""))}"`;
      }
    }
  }
  const inner = serializeChildren(node);
  return `<${tag}${attrs}>${inner}</${tag}>`;
}

function serializeNode(node: SerializableNode): string {
  switch (node.nodeType) {
    case NODE_ELEMENT:
      return serializeElement(node);
    case NODE_TEXT:
      return escapeText(String(node.data ?? node.nodeValue ?? ""));
    case NODE_CDATA_SECTION:
      return `<![CDATA[${String(node.data ?? node.nodeValue ?? "")}]]>`;
    case NODE_PROCESSING_INSTRUCTION:
      return `<?${String(node.target ?? node.nodeName ?? "")} ${String(node.data ?? node.nodeValue ?? "")}?>`;
    case NODE_COMMENT:
      return `<!--${String(node.data ?? node.nodeValue ?? "")}-->`;
    case NODE_DOCUMENT:
    case NODE_DOCUMENT_FRAGMENT:
      return serializeChildren(node);
    case NODE_DOCUMENT_TYPE:
      return serializeDocumentType(node);
    default:
      return "";
  }
}

class XMLSerializerImpl {
  serializeToString(root: unknown): string {
    if (arguments.length < 1) {
      throw new TypeError(
        "Failed to execute 'serializeToString' on 'XMLSerializer': 1 argument required, but only 0 present.",
      );
    }
    if (
      !root ||
      typeof root !== "object" ||
      typeof (root as Partial<SerializableNode>).nodeType !== "number"
    ) {
      throw new TypeError(
        "Failed to execute 'serializeToString' on 'XMLSerializer': parameter 1 is not of type 'Node'.",
      );
    }
    return serializeNode(root as SerializableNode);
  }
}

Object.defineProperty(XMLSerializerImpl, "name", {
  value: "XMLSerializer",
  configurable: true,
});

export function installXmlSerializer(ctx: BootstrapContext): void {
  defineGlobals(ctx.global, { XMLSerializer: XMLSerializerImpl }, { enumerable: false });
}
