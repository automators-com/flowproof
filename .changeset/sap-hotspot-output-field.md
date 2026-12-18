- **An SAP GUI recording says whether a field is shown as a link.** Tosca
  finds an SAP field that is both a hotspot (SAP shows it as a link) and an
  output field (it shows text and takes no input) as a `Link`, and any other
  as a `TextBox`. The recording did not say which a field was, so the
  desktop app's Tosca export typed every field as a `TextBox`, and a check
  on a field such as a sales order's sold-to name could not be found. An SAP
  GUI step's `observed.fingerprint` now carries `hotspot: true` and
  `output_field: true` when they hold (#578). A page check (`page shows X`)
  whose text one control held now also carries that control's fingerprint:
  its type, name, label, screen and these two, so an exporter can check it
  on its screen. Both are read for that one control only, so recording a
  page check is no slower. Replay is unchanged; record a flow again to get
  them.
