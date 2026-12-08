import { aspect } from "@i3cm/lib";

/** Mail filing: one folder per day, then "sender - subject", then the files of the mail. */
export const mailbox = aspect("mailbox", {
  entry: {
    type: "sample:Mail",
    groupBy: ["receivedAt.toString().substring(0, 10)"],
    // a day folder shows its mails as a table
    groupTabs: [{ mails: { columns: { sender: "sender", subject: "subject", received: "receivedAt", attachments: "attachments.count()" } } }],
  },
  nodes: {
    "sample:Mail": {
      attributes: { sender: "sender", subject: "subject", received: "receivedAt", attachmentCount: "attachments.count()" },
      subNodes: { attachments: { path: "attachments", folder: true, dropType: "sample:MailAttachment" } }, // files copied in become attachments
      files: { "mail.eml": "_content", "mail.md": "_texts.`mail.md`", "body.html": "_texts.`body.html`" },
      tabs: { attachments: { path: "attachments", columns: { file: "filename", added: "_createdAt" } } },
      functions: { reply: { url: "/modules/mail/reply" } },
    },
    "sample:MailAttachment": {
      attributes: { file: "filename" },
      files: { "{filename}": "_content" },
    },
  },
  // in this view a mail shows the mailbox icon instead of its default one
  icons: { "sample:Mail": "mailbox.svg" },
});

/** Mails by recipient: a mail with several recipients appears under each of them (the mail exists once). */
export const recipients = aspect("recipients", {
  entry: { type: "sample:Mail", groupBy: ["recipients"], groupTabs: [{ mails: {} }] }, // no columns: shown as a list
  nodes: {
    "sample:Mail": {
      attributes: { sender: "sender", subject: "subject", received: "receivedAt" },
      files: { "mail.eml": "_content", "mail.md": "_texts.`mail.md`" },
      tabs: { attachments: { path: "attachments" } }, // no columns: shown as a list
    },
  },
});
