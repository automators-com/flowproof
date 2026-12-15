- **An SAP GUI recording says which screen each control is on.** A recorded
  web step has carried `observed.fingerprint` since 0.23.20: what kind of
  control the step acted on, its name and label, and the title of its page.
  An SAP GUI step carried none, so an exporter could not tell which controls
  share a screen, and the desktop app's Tosca export gave every SAP step a
  module of its own. An SAP GUI step now records the control's type
  (`GuiCTextField`), its technical name (`VBAK-AUART`), its tooltip as the
  label, the caption of the window it is in (a popup's own caption for a
  control on a popup) and the transaction code. As on the web these are
  labels, never values: a field's text is not recorded, and only a control
  whose text is its caption (a button, a tab, a checkbox) gives it as a
  label. Replay is unchanged, since a fingerprint is never a locator; record
  a flow again to get them.
