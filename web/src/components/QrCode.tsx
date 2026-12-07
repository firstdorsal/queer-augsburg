import { Component } from "preact";
import ReactQrCode from "react-qr-code";

interface QrCodeProps {
    readonly url: string;
    /** What the code is, for screen readers. */
    readonly label?: string;
}
interface QrCodeState {}
export default class QrCode extends Component<QrCodeProps, QrCodeState> {
    render = () => {
        return (
            <div
                className="QrCode"
                role={this.props.label === undefined ? undefined : "img"}
                aria-label={this.props.label}
            >
                <ReactQrCode value={this.props.url} size={256} />
            </div>
        );
    };
}
