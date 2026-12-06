// WyeToolTip: a tooltip that draws `text` exactly as given. QQC2.ToolTip's own text is Text.AutoText, which reads a
// link such as `https://example.com/?q=&lt;3` or `?x=<img src="https://tracker.example/p">` as markup: it shows another
// text, and Qt loads the image. Use it wherever the text holds a link or any other text from outside.
//
// API
//   text: string          what to show, as plain text
//   visible: bool         whether it shows (bind it to the hover of its owner)
//   delay: int            milliseconds before it shows (default Kirigami.Units.toolTipDelay)
import QtQuick
import QtQuick.Controls as QQC2
import org.kde.kirigami as Kirigami

QQC2.ToolTip {
    id: tip

    delay: Kirigami.Units.toolTipDelay
    contentWidth: Math.min(plain.implicitWidth, Kirigami.Units.gridUnit * 30)

    contentItem: QQC2.Label {
        id: plain

        text: tip.text
        textFormat: Text.PlainText
        wrapMode: Text.Wrap
        color: tip.palette.toolTipText
    }
}
