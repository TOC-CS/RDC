import org.tocministries.rdc.MobileStatus;
import java.util.Arrays;

public final class Check {
    private static void require(boolean ok) {
        if (!ok) throw new AssertionError();
    }
    public static void main(String[] args) {
        require("The gateway reported a connected relay. 1 pending operation."
                .equals(MobileStatus.gatewaySummary(true, 1)));
        require("The gateway reported no connected relay. 0 pending operations."
                .equals(MobileStatus.gatewaySummary(false, 0)));
        require(MobileStatus.gatewaySummary(true, Long.MAX_VALUE) == null);
        require(MobileStatus.gatewaySummary(false, -1) == null);
        byte[] p = new byte[32], t = new byte[32], id = new byte[16];
        p[0]=1; t[31]=2; id[15]=3;
        byte[] a = MobileStatus.binding(p,t,id,2);
        t[31]=4;
        byte[] b = MobileStatus.binding(p,t,id,2);
        MobileStatus.Reply ok = MobileStatus.render(1,2,a,a,1,5,false);
        require(ok.code == 12 && !ok.text.isEmpty());
        require(MobileStatus.render(1,2,a,b,1,5,false).code == 7);
        require(MobileStatus.render(1,2,a,a,1,4,false).code == 13);
        require(MobileStatus.render(2,2,a,a,1,5,false).code == 6);
        require(MobileStatus.render(1,2,a,null,2,0,false).code == 3);
        require(MobileStatus.render(1,2,a,null,1,0,false).code == 7);
        require(MobileStatus.render(1,2,a,a,1,5,true).text.isEmpty());
        require(MobileStatus.render(1,2,a,Arrays.copyOf(a,80),1,5,false).code == 0);
        require(MobileStatus.render(1,2,a,a,257,5,false).code == 0);
        require(MobileStatus.render(-1,2,a,a,1,5,false).code == 0);
        require(MobileStatus.render(1,2,a,a,1,5,false).text.equals(ok.text));
        System.out.println("JVM native projection and boundary checks passed");
    }
}
